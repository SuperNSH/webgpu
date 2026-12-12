# Rust/FFI/readback performance pass: checks

Branch `perf/rust-superopt-registry-ffi-readback` off `master` @ 0cf9b5a. Toolchain: rustc 1.100.1 (20ddd0171 2026-11-25), clippy 0.1.100 (20ddd01716 2026-11-25).

## Commands and results

- `cargo fmt --check`: clean.
- `cargo clippy --all-targets -- -D warnings` and `cargo clippy --all-targets --no-default-features -- -D warnings`: clean.
- `cargo test`: lib 55, other suites 58 / 13 / 1 / 26 / 10 / 7 / 0, all passed.
- `cargo test --no-default-features`: lib 55, other suites 58 / 13 / 1 / 26 / 7 / 0, all passed.
- `cargo clippy --target <t> -- -D warnings`, all finished clean:
  - aarch64-apple-ios
  - aarch64-apple-ios-sim
  - aarch64-linux-android
  - x86_64-pc-windows-msvc
  - x86_64-pc-windows-msvc --no-default-features
  - x86_64-unknown-linux-gnu --no-default-features
  - wasm32-unknown-unknown
- `~/.nsh/bin/nsh test` in `examples/tsx-app` (headless, macOS): `101 tests: 101 passed, 0 failed`.
- Banned-comment scan over `git diff master` (added lines with `//`, `/*` or `*` that are not `// why:` or `// SAFETY:`): only pointer/guard dereferences (`*word = ...`) matched; 0 comments.

## Commits

```
6f93e36 fix(offscreen): a readback waits on its ticket's slot instead of a second one
8a7f0af fix(command_encoder): send array descriptors down the checked path
5102773 fix(passes): decode a command batch before taking the pass table's write lock
13999ad docs: changelog and evidence for the performance pass
c3f374c fix(clippy): keep the Android thread_local allow on the callback maps
ba91057 perf(queue): pass writeTexture bytes and the source origin through once
b5209e3 perf(pixels): in-place swizzles, sRGB tables and exact integer alpha conversion
631668d perf(offscreen): present from the map callback without a ticket and bucket the staging pool
9ac15e0 perf(canvas): version-gated view size, busy cleared under the frame's lock, frame ids on the context
019d995 perf(ffi): flat native calls for encoders, buffers, default views and blend constants
e8f5b8b perf(bind_group): hold resources and entries in SmallVecs
5f6d53c perf(passes): batch hot pass commands in JS and record them under one lock
c370744 perf(pump): pad submit counters to 128 bytes and reuse the tick's vectors
5e2cf0d perf: one Arc per device and buffer entry, field reads without entry clones
6a7b1c2 perf(command_encoder): admit and act under one write lock
c8b3b9c test(registry): count the locks inserts and bindings take
b60c321 perf: parking_lot mutexes and Fx maps for the per-id globals
31634e8 perf(registry): parking_lot tables, 11-bit generations and tag-dispatched bindings
```

## Tests seen failing first

Each test below was run against the old code or a mutation of the new code and failed as shown, then passed on the branch.

- `registry::tests::a_stale_id_stays_rejected_past_256_reuses_of_its_slot`
  FAILED: assertion `left == right` failed: reuse 255 (left: Some(255), right: None)
- `api::bind_group::tests::a_bound_object_is_found_by_its_tag_and_a_wrong_one_is_named`
  mutation (sampler arm dropped from the tag dispatch): thread 'api::bind_group::tests::a_bound_object_is_found_by_its_tag_and_a_wrong_one_is_named'  panicked at src/api/bind_group.rs:280:9: | assertion failed: matches!(Bound::object(sampler), Ok(Bound::Sampler(_))) | note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
- `registry::tests::freed_slots_are_reused_first_freed_first`
  mutation (LIFO push_free): thread 'registry::tests::freed_slots_are_reused_first_freed_first'  panicked at src/registry.rs:92:13: | test result: FAILED. 4 passed; 1 failed; 0 ignored; 0 measured; 33 filtered out; finished in 0.00s
- `registry::tests::an_insert_takes_one_write_lock`
  two-lock insert_with: thread 'registry::tests::an_insert_takes_one_write_lock'  panicked at src/registry.rs:463:9: | assertion `left == right` failed |   left: (0, 2) |  right: (0, 1) | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 38 filtered out; finished in 0.00s
- `api::bind_group::tests::a_bound_object_is_found_by_its_tag_and_a_wrong_one_is_named (lock count)`
  sequential probing: thread 'api::bind_group::tests::a_bound_object_is_found_by_its_tag_and_a_wrong_one_is_named'  panicked at src/api/bind_group.rs:278:9: | assertion `left == right` failed |   left: (3, 0) |  right: (1, 0) | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 38 filtered out; finished in 0.03s
- `api::command_encoder::tests::an_encoder_command_takes_one_write_lock`
  thread 'api::command_encoder::tests::an_encoder_command_takes_one_write_lock'  panicked at src/api/command_encoder.rs:891:9: | assertion `left == right` failed |   left: 2 |  right: 1
- `api::device::tests::a_device_entry_clones_one_reference`
  thread 'api::device::tests::a_device_entry_clones_one_reference'  panicked at src/api/device.rs:244:9: | assertion `left == right` failed |   left: 72 |  right: 8 | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 40 filtered out; finished in 0.00s
- `api::buffer::tests::a_buffer_entry_clones_one_reference`
  thread 'api::buffer::tests::a_buffer_entry_clones_one_reference'  panicked at src/api/buffer.rs:424:9: | assertion `left == right` failed |   left: 72 |  right: 8 | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 41 filtered out; finished in 0.00s
- `pump::tests::submit_counters_sit_on_cache_lines_of_their_own`
  thread 'pump::tests::submit_counters_sit_on_cache_lines_of_their_own'  panicked at src/pump.rs:317:9: | assertion `left == right` failed |   left: 8 |  right: 128 | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 42 filtered out; finished in 0.00s
- `render_pass_encoder::tests::a_command_batch_records_under_one_lock_without_allocating`
  per-command record (naive encode): assertion left: 25 right: 1 (write locks)
- `commands.test.tsx › pass command batching › a pass's draws reach native in one call at end()`
  old JS: expected ["setVertexBuffer","setViewport","setScissorRect","setStencilReference","end"] to equal ["encodeAndEnd"]
- `commands.test.tsx › pass command batching › a batched command still throws its TypeError where it is called`
  parity guard: passes on the old (unbatched) JS too, so the messages match what Rust threw
- `api::canvas_context::tests::a_canvas_reports_its_view_size_only_when_it_changed`
  ungated (always answers, as nativeSurface did): thread 'api::canvas_context::tests::a_canvas_reports_its_view_size_only_when_it_changed'  panicked at src/api/canvas_context.rs:1331:9: | assertion `left == right` failed |   left: Some([1.0, 30.0, 20.0]) |  right: None | test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 44 filtered out; finished in 0.00s
- `commands.test.tsx › per-frame objects come from flat native calls, odd descriptors from the checked path`
  old JS: expected ["create","create","create","finish"] to equal ["createLabeled","createLabeled","create","finishPlain"]
- `pending::tests::a_continuation_runs_once_its_work_is_filled_or_at_once_if_it_was`
  mutation (fill drops the continuation): thread 'pending::tests::a_continuation_runs_once_its_work_is_filled_or_at_once_if_it_was'  panicked at src/pending.rs:162:9: | assertion `left == right` failed |   left: 0
- `surface::offscreen::tests::a_delivered_frame_takes_no_ticket_and_wakes_the_pump`
  old deliver: assertion left: 1 right: 0 (a pending ticket was held)
- `surface::offscreen::tests::staged_readbacks_come_in_buckets_and_the_pool_keeps_the_most_recent`
  old pool: assertion failed: buffer.size().is_multiple_of(STAGING_GRANULE)
- `surface::offscreen::tests::a_resize_within_a_bucket_reuses_the_pooled_buffer`
  old pool: a new 49152-byte buffer instead of the pooled 16384-byte one (BufferId(3,1) != BufferId(0,1))
- `bytes::tests::red_and_blue_swap_in_place_at_any_alignment`
  mutation (wrong SWAR shift): assertion failed: offset 0 (equivalence test vs the per-pixel swap)
- `api::queue::tests::the_srgb_tables_stay_within_one_step_of_powf`
  mutation (512-step table): panicked "0.000456: 0 vs 2"
- `api::image_bitmap::tests::alpha_conversion_matches_exact_division_for_every_byte_pair`
  mutation ((v*a+128)>>8): "213 * 3 left: 2 right: 3"; mutation (16-bit reciprocal): "1 / 1 left: 0 right: 255"
- `api::queue::tests::eight_bit_targets_take_the_staged_pixels_without_copying`
  old copy (rgba.to_vec()): thread 'api::queue::tests::eight_bit_targets_take_the_staged_pixels_without_copying'  panicked at src/api/queue.rs:539:13: | assertion `left == right` failed: Rgba8Unorm
- `api::queue::tests::eight_bit_targets_take_the_staged_pixels_without_copying`
  old copy (rgba.to_vec()): thread 'api::queue::tests::eight_bit_targets_take_the_staged_pixels_without_copying' (29369472) panicked at src/api/queue.rs:539:13: | assertion `left == right` failed: Rgba8Unorm
- `api::{render,compute}_pass_encoder::tests::a_batch_naming_its_own_pass_as_a_resource_is_a_type_error`
  decode under the pass write lock: both panicked "encode deadlocked: Timeout" after 5 s
- `commands.test.tsx › an array is not a descriptor on the flat paths`
  plainLabel accepted []: expected "ok" to be "TypeError"
- `surface::offscreen::tests::a_readback_reports_what_its_ticket_was_filled_with`
  two slots: assertion failed, left: "None" right: "Some(Err(NativeError { name: OperationError, message: \"the GPU stalled\" }))"
