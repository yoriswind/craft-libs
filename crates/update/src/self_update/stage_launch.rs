//! Starts and owns the exact executable from a verified staging result.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use winsafe::co;

use super::{
    AuthenticodePublisher, StagedWindowsPortable,
    stage::{MAX_ARCHIVE_BYTES, open_pinned_file},
};
use crate::{Stop, http::sha256_file, portable, process};

/// The specific child created from a verified isolated executable. Until the app records a
/// durable ownership decision, dropping this value stops the uncommitted child.
pub struct StagedWindowsChild {
    child: Child,
    _image: File,
    _directories: Vec<File>,
    directory: LaunchDirectory,
    retained: bool,
}

enum LaunchDirectory {
    Temporary(tempfile::TempDir),
    Preserved(PathBuf),
}

impl LaunchDirectory {
    fn path(&self) -> &Path {
        match self {
            Self::Temporary(directory) => directory.path(),
            Self::Preserved(directory) => directory,
        }
    }

    fn preserve(&mut self) {
        if let Self::Temporary(directory) = self {
            directory.disable_cleanup(true);
        }
    }
}

impl StagedWindowsChild {
    /// The original child PID, to match against its startup acknowledgement.
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// The private directory this child was started in.
    pub fn directory(&self) -> &Path {
        self.directory.path()
    }

    /// Take the inherited channel for this exact child. It can be taken once.
    pub fn take_pipes(&mut self) -> Option<(ChildStdin, ChildStdout)> {
        Some((self.child.stdin.take()?, self.child.stdout.take()?))
    }

    /// Observe the owned process handle, including after the private channel is closed.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    /// Transfer the process and private directory lifetime to the app's durable recovery policy.
    /// Call once ownership may have been published, before dropping the launch owner.
    pub fn retain_for_recovery(&mut self) {
        self.retained = true;
        self.directory.preserve();
    }

    /// Reopen a preserved private editor using the executable digest from the caller's
    /// durable grant. The caller must authorize recovery of the private profile, acquire its
    /// writer lease in the receiver, and authenticate the new child before using it.
    /// A failed startup can stop this child but must leave its existing profile intact.
    pub fn restart_isolated(
        private_parent: &Path,
        image: &Path,
        expected_sha256: &str,
        argument: &OsStr,
        stop: &Stop,
        verify_capability: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<Self, String> {
        stop.check()?;
        let directory = image.parent().ok_or("the saved update image has no launch directory")?;
        let name = image.file_name().ok_or("the saved update image has no file name")?;
        let parent = private_parent.canonicalize().map_err(problem)?;
        portable::validate_owned_directory(private_parent, directory)?;
        let directory = directory.canonicalize().map_err(problem)?;
        if directory.parent() != Some(parent.as_path()) {
            return Err("the saved update image must be in its private launch directory".into());
        }
        let pins = pin_directories(&directory)?;
        portable::validate_owned_directory(&parent, &directory)?;
        if private_parent.canonicalize().map_err(problem)? != parent {
            return Err("the private launch parent changed".into());
        }
        let executable = directory.join(name);
        let image = open_pinned_file(&executable)?;
        if sha256_file(&executable)? != expected_sha256 {
            return Err("the saved update executable differs from the durable grant".into());
        }
        let original = std::env::current_exe().map_err(problem)?;
        let _source = open_pinned_file(&original)?;
        if AuthenticodePublisher::verify(&executable)? != AuthenticodePublisher::verify(&original)? {
            return Err("the saved update executable has a different publisher".into());
        }
        verify_capability(&executable)?;
        spawn_pinned(&executable, LaunchDirectory::Preserved(directory), image, pins, argument, stop)
    }
}

impl Drop for StagedWindowsChild {
    fn drop(&mut self) {
        if self.retained || matches!(self.child.try_wait(), Ok(Some(_))) {
            return;
        }
        // Use the actual process handle. A PID alone cannot identify a child after exit.
        if self.child.kill().is_ok() {
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                match self.child.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(_) => break,
                }
            }
        }
        // A process whose exit is uncertain may still be using its image or profile.
        self.directory.preserve();
    }
}

impl StagedWindowsPortable {
    /// Start the verified entry alone in a private directory with inherited stdin and stdout.
    /// `private_parent` must already be owner-only. `verify_capability` checks the pinned launch
    /// image before the private startup switch is used. The app binds its readiness handshake
    /// to `nonce` and the original child before sending any work.
    pub fn spawn_isolated(
        &self,
        private_parent: &Path,
        nonce: &str,
        argument: &OsStr,
        stop: &Stop,
        verify_capability: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<StagedWindowsChild, String> {
        if nonce.len() != 64 || !nonce.bytes().all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)) {
            return Err("invalid staged editor launch nonce".into());
        }
        stop.check()?;
        portable::validate_owned_directory(private_parent, private_parent)?;
        let parent = private_parent.canonicalize().map_err(problem)?;
        let mut pins = pin_directories(&parent)?;
        portable::validate_owned_directory(private_parent, private_parent)?;
        if private_parent.canonicalize().map_err(problem)? != parent {
            return Err("the private launch parent changed".into());
        }
        let directory = tempfile::Builder::new().prefix(&format!(".standby-{}-", &nonce[..32])).tempdir_in(&parent).map_err(problem)?;
        let directory_pin = pin_directory(directory.path())?;
        let name = self.executable().file_name().ok_or("the verified executable has no filename")?;
        let executable = directory.path().join(name);
        let image = copy_and_pin_entry(self.executable(), &executable, self.executable_sha256())?;
        verify_capability(&executable)?;

        for folder in ["tmp", "roaming", "local"] {
            fs::create_dir(directory.path().join(folder)).map_err(problem)?;
        }
        pins.push(directory_pin);
        spawn_pinned(&executable, LaunchDirectory::Temporary(directory), image, pins, argument, stop)
    }
}

fn spawn_pinned(
    executable: &Path,
    // On failure, the later parameters drop first and release the file locks.
    directory: LaunchDirectory,
    image: File,
    mut pins: Vec<File>,
    argument: &OsStr,
    stop: &Stop,
) -> Result<StagedWindowsChild, String> {
    let temporary = directory.path().join("tmp");
    let roaming = directory.path().join("roaming");
    let local = directory.path().join("local");
    for folder in [&temporary, &roaming, &local] {
        pins.push(pin_directory(folder)?);
    }
    let system_directory = winsafe::GetSystemDirectory().map_err(|error| error.to_string())?;
    let windows = Path::new(&system_directory).parent().ok_or("the Windows system directory has no parent")?;
    let mut command = process::command(executable);
    command.env_clear().env("SystemRoot", windows).env("WINDIR", windows);
    command.env("TMP", &temporary).env("TEMP", &temporary).env("APPDATA", roaming).env("LOCALAPPDATA", local);
    command.arg(argument).current_dir(directory.path()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    stop.check()?;
    let child = command.spawn().map_err(problem)?;
    Ok(StagedWindowsChild { child, _image: image, _directories: pins, directory, retained: false })
}

fn pin_directories(path: &Path) -> Result<Vec<File>, String> {
    let ancestors: Vec<_> = path.ancestors().filter(|ancestor| ancestor.is_absolute()).collect();
    ancestors.into_iter().rev().map(pin_directory).collect()
}

fn pin_directory(path: &Path) -> Result<File, String> {
    let directory = OpenOptions::new()
        .access_mode(0)
        .share_mode((co::FILE_SHARE::READ | co::FILE_SHARE::WRITE).raw())
        .custom_flags((co::FILE_FLAG::BACKUP_SEMANTICS | co::FILE_FLAG::OPEN_REPARSE_POINT).raw())
        .open(path)
        .map_err(problem)?;
    let meta = directory.metadata().map_err(problem)?;
    if !meta.is_dir() || meta.file_attributes() & co::FILE_ATTRIBUTE::REPARSE_POINT.raw() != 0 {
        return Err("the staged editor must launch beneath plain directories".into());
    }
    Ok(directory)
}

fn copy_and_pin_entry(source: &Path, destination: &Path, expected: &str) -> Result<File, String> {
    let mut entry = open_pinned_file(source)?;
    if !(1..=MAX_ARCHIVE_BYTES).contains(&entry.metadata().map_err(problem)?.len()) {
        return Err("the staged executable size is outside the portable package limit".into());
    }
    let mut copy = OpenOptions::new().create_new(true).write(true).open(destination).map_err(problem)?;
    io::copy(&mut entry, &mut copy).map_err(problem)?;
    copy.sync_all().map_err(problem)?;
    drop(copy);
    let image = open_pinned_file(destination)?;
    if sha256_file(destination)? != expected {
        return Err("the isolated executable differs from the verified release".into());
    }
    Ok(image)
}

fn problem(error: io::Error) -> String {
    error.to_string()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use craft_ui::testing::trial;
    use std::cell::Cell;

    #[trial]
    fn an_unstarted_child_releases_its_pins_before_removing_the_temporary_copy() {
        let parent = tempfile::tempdir().unwrap();
        let directory = tempfile::tempdir_in(parent.path()).unwrap();
        let path = directory.path().to_owned();
        fs::create_dir(path.join("tmp")).unwrap();
        let executable = path.join("editor.exe");
        fs::write(&executable, b"isolated fixture").unwrap();
        let image = open_pinned_file(&executable).unwrap();
        let pins = vec![pin_directory(&path).unwrap()];

        // The missing roaming directory fails before a process can be spawned.
        assert!(spawn_pinned(&executable, LaunchDirectory::Temporary(directory), image, pins, OsStr::new("--unused"), &Stop::default()).is_err());
        assert!(!path.exists(), "a failed launch left its private copy on disk");
    }

    #[trial]
    fn recovery_keeps_the_private_profile_when_the_saved_image_differs() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("saved-update");
        let profile = directory.join("profile");
        fs::create_dir_all(&profile).unwrap();
        let state = profile.join("draft");
        fs::write(&state, b"editor recovery").unwrap();
        let executable = directory.join("app.exe");
        fs::write(&executable, b"different executable").unwrap();
        let checked = Cell::new(false);
        let result =
            StagedWindowsChild::restart_isolated(root.path(), &executable, &"00".repeat(32), OsStr::new("--reopen"), &Stop::default(), |_| {
                checked.set(true);
                Ok(())
            });
        assert!(result.is_err_and(|error| error.contains("differs from the durable grant")));
        assert!(!checked.get());
        assert_eq!(fs::read(&state).unwrap(), b"editor recovery");
    }
    #[craft_ui::testing::trial]
    fn the_isolated_launch_copy_has_the_staged_bytes_and_stays_pinned() {
        let directory = tempfile::tempdir().unwrap();
        let entry = directory.path().join("entry.txt");
        let isolated = directory.path().join("isolated.txt");
        let different = directory.path().join("different.txt");
        fs::write(&entry, b"staged bytes").unwrap();
        fs::write(&different, b"different bytes").unwrap();

        let digest = sha256_file(&entry).unwrap();
        let wrong = sha256_file(&different).unwrap();
        let image = copy_and_pin_entry(&entry, &isolated, &digest).unwrap();
        assert_eq!(sha256_file(&isolated).unwrap(), digest);
        assert!(OpenOptions::new().write(true).open(&isolated).is_err());
        let refused = directory.path().join("refused.txt");
        assert!(copy_and_pin_entry(&entry, &refused, &wrong).is_err());
        drop(image);
        assert!(OpenOptions::new().write(true).open(&isolated).is_ok());
    }
}
