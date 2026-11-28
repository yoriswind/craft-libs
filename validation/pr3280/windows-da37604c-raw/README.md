# Existing native Windows output for PR #3280

Exact source: [`da37604cce55d6a235c8e83f9ebd3101b2514064`](https://github.com/storytold/craft-libs/commit/da37604cce55d6a235c8e83f9ebd3101b2514064), tree `d8483f1a4d509a2781fddee981fb22a8f9822a7f`.

These are the complete captured stdout **and stderr** requested in [the follow-up review](https://github.com/storytold/craft-libs/pull/3280#pullrequestreview-6099900132), from the existing 2026-11-28 native Windows commands. No command was rerun to prepare this upload. See the [earlier summary](../windows-da37604c.md) and [machine-readable result fields and hashes](results.json).

| Check / exact test | Complete command output | Cargo exit | Wrapper exit |
| --- | --- | --- | --- |
| Strict all-target Clippy | [00-clippy.txt](00-clippy.txt) | 0 | 0 |
| `msi_migrate::tests::a_move_stops_after_failed_removal_and_never_rolls_back_a_successful_install` | [01-msi-removal-install.txt](01-msi-removal-install.txt) | 0 | 125 |
| `msi_migrate::tests::a_failed_move_keeps_the_install_reason_and_the_rollback_outcome` | [02-msi-rollback.txt](02-msi-rollback.txt) | 0 | 0 |
| `install::windows::tests::installer_status_distinguishes_cancel_and_keeps_failure_log_context` | [03-installer-status-log.txt](03-installer-status-log.txt) | 0 | 0 |
| `install::windows::tests::a_cancelled_waiting_msi_never_starts_its_installer` | [04-waiting-cancellation.txt](04-waiting-cancellation.txt) | 0 | 0 |
| `msi_context::tests::unavailable_context_never_becomes_a_fresh_install` | [05-msi-context.txt](05-msi-context.txt) | 0 | 0 |
| `msi_copy::tests::a_registration_in_the_other_context_is_another_copys_and_stops_the_update` | [06-msi-other-context.txt](06-msi-other-context.txt) | 0 | 0 |
| `msi_copy::tests::the_update_stops_unless_exactly_one_product_is_registered` | [07-msi-registration-count.txt](07-msi-registration-count.txt) | 0 | 0 |
| `self_update::helper::reason_tests::translatable_update_failure_pair_survives_reload_and_done` | [08-restart-reload.txt](08-restart-reload.txt) | 0 | 0 |
| `self_update::helper::reason_tests::translatable_update_failure_keeps_legacy_bounds_and_opaque_text` | [09-restart-plaintext-fallback.txt](09-restart-plaintext-fallback.txt) | 0 | 0 |
| `self_update::tests::restart_reasons_remain_structured_until_start` | [10-restart-structured-reason.txt](10-restart-structured-reason.txt) | 0 | 0 |

Each focused command selected one test and passed it, with zero failures and zero ignored. Strict Clippy used `--no-deps --locked -p craft-update --features screen-testing --all-targets --jobs 2 -- -D warnings`. Each test used `--locked -p craft-update --features screen-testing --lib --jobs 2 <exact-name> -- --test-threads=1 --exact`.

The first focused command's Cargo result was 0 and its test passed, but the outer wrapper returned **125**, because an owned MSVC `VCTIP.EXE` remained after Cargo and the drain interval. This is preserved as the actual wrapper result, not relabeled a clean managed pass. The final record confirms the owned job closed with zero remaining owned processes/readers. The other nine focused wrappers and strict Clippy exited 0. Source, HEAD and lockfile checks were unchanged for all eleven records; aggregate source and dependency binding hashes are recorded in `results.json`.

## Deterministic sanitization

Absolute checkout, toolchain, target, workspace and home roots were replaced by `<checkout>`, `<toolchain>`, `<target>`, `<workspace>` and `<user-home>` where present. The Cargo executable's absolute path is `<cargo>` in argv. Unrelated host/control state and process identifiers are omitted from the **result-field projection**; the full command stdout and stderr are retained, including Cargo manifest/patch warnings and compilation output. Empty streams remain empty. Original stream line endings are retained. Per-stream redaction counts, original raw SHA-256 hashes and sanitized stream/file hashes appear in `results.json`. No credential-pattern matches occurred in these command streams.

The source uses fixtures/stubs; no production installer was run for these tests. This output supplies requested validation evidence, not a reviewer approval or a new platform-wide suite claim.
