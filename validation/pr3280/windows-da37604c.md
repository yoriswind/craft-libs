# Native Windows validation for craft-update PR #3280

Validated source: [`da37604cce55d6a235c8e83f9ebd3101b2514064`](https://github.com/storytold/craft-libs/commit/da37604cce55d6a235c8e83f9ebd3101b2514064), tree `d8483f1a4d509a2781fddee981fb22a8f9822a7f`, including upstream main `923a3dcf336cb77a8cc218a9a2d10a56417c6b57`.

These local native Windows x86-64 MSVC checks ran on 2026-11-28. They address [the requested Windows validation](https://github.com/storytold/craft-libs/pull/3280#pullrequestreview-6090210955), rather than substituting Linux or historical macOS results.

## Compilation

```text
cargo clippy --no-deps --locked -p craft-update --features screen-testing --all-targets --jobs 2 -- -D warnings
```

Cargo and the outer wrapper both exited **0**. All applicable Windows targets compiled. The source, HEAD and lockfile were unchanged through completion.

## Focused results

Each command used the exact named filter:

```text
cargo test --locked -p craft-update --features screen-testing --lib --jobs 2 <name> -- --test-threads=1 --exact
```

Every command selected and passed **one test**, with zero failed and zero ignored. These are ten focused results, not a full-platform or full-crate test-suite claim.

| Exact test name | Passed / failed / ignored | Cargo exit | Wrapper exit |
| --- | --- | --- | --- |
| `msi_migrate::tests::a_move_stops_after_failed_removal_and_never_rolls_back_a_successful_install` | 1 / 0 / 0 | 0 | 125 |
| `msi_migrate::tests::a_failed_move_keeps_the_install_reason_and_the_rollback_outcome` | 1 / 0 / 0 | 0 | 0 |
| `install::windows::tests::installer_status_distinguishes_cancel_and_keeps_failure_log_context` | 1 / 0 / 0 | 0 | 0 |
| `install::windows::tests::a_cancelled_waiting_msi_never_starts_its_installer` | 1 / 0 / 0 | 0 | 0 |
| `msi_context::tests::unavailable_context_never_becomes_a_fresh_install` | 1 / 0 / 0 | 0 | 0 |
| `msi_copy::tests::a_registration_in_the_other_context_is_another_copys_and_stops_the_update` | 1 / 0 / 0 | 0 | 0 |
| `msi_copy::tests::the_update_stops_unless_exactly_one_product_is_registered` | 1 / 0 / 0 | 0 | 0 |
| `self_update::helper::reason_tests::translatable_update_failure_pair_survives_reload_and_done` | 1 / 0 / 0 | 0 | 0 |
| `self_update::helper::reason_tests::translatable_update_failure_keeps_legacy_bounds_and_opaque_text` | 1 / 0 / 0 | 0 | 0 |
| `self_update::tests::restart_reasons_remain_structured_until_start` | 1 / 0 / 0 | 0 | 0 |

The cases cover MSI scope guards, removal/install/rollback paths and combined structured failure reasons, cancellation while waiting for the installer, installer return status and log attribution, and restart-helper structured reasons with the existing plain-text fallback. They use fixtures and stubs; no production installer was run.

**Wrapper limitation:** the first test compiled in 7m 31s, ran and passed, and Cargo exited 0. Its outer wrapper exited 125 because a verified owned Visual C++ telemetry process (`VCTIP.EXE`) remained after Cargo and the drain interval. Its final closure record confirms the owned job closed with no active owned processes or remaining source readers. This first result is **not a clean wrapper pass**. The other nine focused commands exited Cargo 0 / wrapper 0.

The source commit, tree and lockfile were unchanged throughout all eleven commands.

## Current-head hosted CI and review

The final-head snapshot records **15 successful check conclusions and 15 conditional skips** on `da37604c`. The [Workspace run](https://github.com/storytold/craft-libs/actions/runs/46176682929) completed its Ubuntu build, strict lint, three selected test shards, aggregate gate, MSRV and UI/settings WASM gates successfully. [Workspace documentation](https://github.com/storytold/craft-libs/actions/runs/46176682629), [the update crate with its UI feature alone](https://github.com/storytold/craft-libs/actions/runs/46176682713), and the lockfile check also succeeded.

The full-native/PDF jobs and Windows/macOS Workspace legs were conditionally skipped for this pull-request event without the enabling labels. They are not platform execution evidence; the local Windows results above are separate. A successful Sonar workflow wrapper is not a claim of coverage generation or analysis.

The PR was mergeable but review-blocked in that snapshot: Fred's latest formal review remained `CHANGES_REQUESTED`. These results supply the requested validation evidence; they do not constitute reviewer approval or new macOS validation.
