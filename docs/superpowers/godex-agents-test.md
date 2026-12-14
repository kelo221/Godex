# Godex Agents dock acceptance

Run `cargo test --locked --manifest-path apps/zcode-gpui/Cargo.toml --features godex-preview --lib agents_dock`.
Use an isolated workspace with one running worker, an Explore child, and
completed, cancelled and failed tasks. Keep a draft in the main composer.

1. In desktop preview open the right dock with Ctrl+Alt+B or Cmd+Alt+B
   and select **Agents**. Check the empty state in a new conversation.
   Verify that the default build and Android retain their original tabs.
2. With only agents running, click the composer activity indicator. Expect
   the Agents tab. With terminals or workflows also running, ensure Review
   still provides the controls for all background work.
3. Check the live worker and its indented child. Select the worker, then
   the child. Verify that Back returns to the worker before the agent list.
   Type into the original draft at each stage. The main conversation and
   its attachments must remain selected throughout dock navigation.
4. Compare the selected and actual model and effort against available
   child metadata. Missing fields must never show the main model by default.
   Check todo progress and summaries. Verify Stop is available only for
   a cancellable live execution. Open the full transcript separately and
   confirm read-only navigation and return to the original draft.
5. Expand completed activity, including nested rows. Verify failed and
   blocked work stays visible. Check pagination and refresh. Change
   workspace or thread while details are open and verify no stale detail
   or control remains. Check wide and narrow desktop layouts with long
   titles in both English and Simplified Chinese.
