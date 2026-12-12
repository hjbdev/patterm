# Rune correctness checks

12 December 2026 · base `4058386fbc31d7d519777ed1ae18f06dc40b9929` · branch `patterm/rune-ui-spike`

For current side-by-side checks, see the [isolated browser suite](parity/README.md). It includes commands to reproduce the notification and multiline task regressions.

## What passed

234 tests passed in Europe/Berlin and 234 passed in UTC. These are the same 234 tests run twice. Four regressions failed when first run against the original implementation. The revised suite adds 14 tests in existing modules to the previous 220. The release browser client also ran in Chrome at 1280 × 800 and 390 × 844.

Run from the worktree root with the locked dependencies available.

```sh
TZ=Europe/Berlin mbx test --offline --locked --manifest-path ui/Cargo.toml
TZ=UTC mbx test --offline --locked --manifest-path ui/Cargo.toml
mbx test --offline --locked --manifest-path ui/Cargo.toml correctness
git diff --check
```

For browser checks build in a disposable checkout with `bash ui/scripts/build-web.sh`. This replaces that checkout’s web output. The verification run staged wasm-bindgen output separately to preserve the existing preview. The SHA-256 of the original preview WASM was `23b5d99661e998dfb0ac6062cc7c297f74c3fa4157fec7bd4b34a1bedafa6fe5`. The tested replacement was `4e4676f6bc07b24c6f75b20bc520f0dafef05ac37b48e002f73c5d907439a4b8`. The existing preview was used as the browser baseline. The source baseline for the Rust failures was the Git revision above.

## Browser evidence

The browser ran the actual WASM client against the previous parity fixture with synthetic projects, sessions, history and uploads. The isolated server logged requests and rejected mismatched project/session pairs. No launch, message, schedule, settings write or terminal input went to a live harness. The fixture itself is external to this repository. The checks below describe its required responses. For each check start with a fresh browser page.

1. **Library, ISSUE-001.** At phone width open Library, then Settings and Back. The original opened the thread list. The rebuilt page returned to Library. Chrome reported the same location before and after, including the Context section and Home screen.
2. **Project ownership, ISSUE-002.** Start in `proj_patterm`, select all threads and open `sess_popdog`. The original posted to the old project and showed stale chips when the fixture rejected the request. The live review had seen empty chips and a 422. The rebuilt client requested `/api/projects/proj_popdog/context/session_context` with that session ID, including on reload. Check the request body and path together. The fixture uses similar chip labels on both projects. A Rust regression also verifies the owning project and session key.
3. **Licence access, ISSUE-003.** Open Settings → About. The static “Bundled” label became a reader. Chrome displayed page 1 of 416. The disconnected-view test clicks the reader without a server and compares all pages joined with line breaks to the repository notices. Regenerating notices reported 758 components and left the file unchanged.
4. **Draft isolation, ISSUE-004.** Enter `PRIVATE AGENT DRAFT 5333` in the first thread and switch to another. The old editor carried the text across. The new accessibility tree contained it in A, omitted it in B and contained it again on returning to A. Draft text was absent from the URL. The bot regression independently switches between assistant and catwalk. Both editor tests failed on the original code.
5. **Reload, ISSUE-005.** With Creator Summary Pipeline selected, reload. The original opened Rune Frontend Rewrite. Chrome reported identical decoded locations before and after in the rebuilt browser, with `proj_popdog` and `sess_popdog`. IDs are validated against the workbench. In-memory drafts survive navigation and socket loss only. A full reload restores location and discards unsent text.
6. **Disconnect, ISSUE-006.** Drop the socket after receiving a synthetic prompt and before acknowledging it. Previously the controls stayed visible and the row remained “Sending”. The new reconnect screen blocks the composer. The original offline regression cleared “still mine”. The fixed test retains it, refuses a todo and terminal creation and finds no invented records.
7. **Refresh, ISSUE-007.** Search History for a missing term and refresh with a session selected. Previously two successful history reads left “Loading…”. Chrome now retained the query and displayed the empty result. The state test interleaves session and project generations, injects late failures and switches projects before an old success arrives.
8. **Paging and search.** Return 40 conversations, then a single result at offset 40. Filtering originally saw only the first page. With “History row 41” entered, Load more issued `?limit=40&offset=40` and showed the matching row and Resume action. Search whole project issued `/history/search?query=no-such-history-5333&limit=50`. The synthetic result titled “Body match outside first page” appeared despite the title mismatch. The same list machinery uses server totals for todos and scratchpads. Their multi-page paths were checked in code. Chrome coverage used history for the pagination replay.
9. **Attachments.** The original launcher and bot controls had no activation handlers. Chrome raised two file chooser events. Selecting `before.log` uploaded it to the fixture, once without a process and once for `proc_assistant`. The captured launch request contained `initial_attachments` and the bot request contained `attachments`, each with the returned path. A separate regression resolves an upload after switching recipients and a launch after changing projects. Launching with files on a paired host remains disabled with an explanation.

## Delivery and dates

The unknown-delivery run logged one agent send, a fresh subscription, a transcript fetch and a delivery lookup using the original ID `cf61ee72-0757-4fae-9cb9-afca9a514906`. Returning `{"state":"unknown"}` kept the message and the Unconfirmed warning. A separate run returned `{"state":"accepted"}` for `78552a5c-1684-4b7f-b005-e085284d0c53` and cleared the warning and retry action. Each log contains exactly one agent send. This verifies client behaviour under both responses. Only a real provider could establish what happened beyond the server.

The original one-off scheduler used zero offset on native and the current offset in the browser. At 09:00 Berlin time that produced 09:00 UTC on native year-round. The new test checks 08:00 UTC on 14 January 2027 and 07:00 UTC on 14 July 2027. It rejects 29 February 2027, the skipped 02:30 on 28 March and the repeated 02:30 on 31 October. An explicit +02:00 resolves that last time to 00:30 UTC. Cross-check independently with the system timezone database.

```sh
TZ=Europe/Berlin date -d '2027-01-14 08:00 UTC' '+%F %T %z'
TZ=Europe/Berlin date -d '2027-07-14 07:00 UTC' '+%F %T %z'
TZ=Europe/Berlin date -d '2026-12-08 23:30 UTC' '+%F %T %z'
```

The last timestamp is 9 December in Berlin and 8 December in UTC. The day-grouping regression checks the viewer's local date. Bot timestamps also use each message's own offset.

## Appearance and limits

The original width was constant and the desktop diff tree always mounted. Rune runtime tests now measure both header and transcript at 680 and 1040 pixels, then separately switch review layout and confirm the desktop tree disappears without changing the selected file. Another test serialises the saved appearance, applies the response to a fresh client and checks the terminal cell metrics at 20 and 10 pixels and conversation sizes at 18 and 12 pixels. No live preferences were changed. Rune still uses bundled fonts. Family pickers and other Vue-only preferences are labelled accordingly.

This work addresses the correctness findings. Separate parity work remains for terminal selection, scrollback and search, live media and figures, voice calls, the full host model catalogue and administrative workflows. No physical phone, GPU timing, paired host, real scheduled execution or provider delivery was tested. The browser evidence is synthetic and the Rust tests cover local state and rendering. The original preview and installed services were left alone.

## Adversarial review of bb379827

Six regression cases failed before their respective fixes. The seven Rune tests with
`adversarial_` in their names also cover resize ordering. All run without a provider.

- Returning through browser history within one project erased unsaved fields. The test now checks the same draft and search after returning.
- Repeating one revision produced `onceonce`. Subscription now precedes the HTTP read. The client reconciles buffered events by epoch and revision, rejects obsolete requests and reads again on gaps. The test checks a single `once` and a delayed snapshot.
- The agent composer assumed control before the server granted it. The test verifies that observing, claiming and losing control follow the server's ownership events.
- Switching terminals inherited control. A late claim could also grant it to the wrong terminal. The test now includes a workbench update removing the final terminal, which previously left its subscription active.
- A snapshot from the previous terminal replaced the selected grid. The protocol test rejects it. A separate test checks that subscribe and resize share an increasing sequence.
- An older appearance reply could restore Narrow after Wide. Rune serialises saves and keeps the latest pending choice. The server test writes appearance settings, closes the database pools, reconstructs the server and checks the full saved record.

Run from the branch root with the locked dependencies cached.

```sh
for zone in Europe/Berlin UTC; do
  TZ="$zone" mbx test --manifest-path "$PWD/ui/Cargo.toml" --locked --offline || exit 1
done
CARGO_PROFILE_TEST_DEBUG=0 CARGO_INCREMENTAL=0 mbx test --locked --offline -p patterm-server --test contract -- --exact \
  settings_round_trip appearance_survives_reopening_the_server \
  the_socket_keeps_its_lanes_gate_and_bounds bot_send_with_a_client_message_id_never_delivers_twice
```

All 241 Rune tests passed in each time zone and the release WASM built successfully. All four selected server contracts passed with isolated storage. The duplicate bot case uses a seeded message ID. It does not measure provider delivery.

Chromium ran the release WASM against a synthetic server. Two copies of revision 13 rendered one `SINGLE-DELTA`. Switching between two sessions five times including the initial selection ended on the third result for the first session. The browser serialised the delayed reads, so the reordered reply check relies on the Rust regression. A draft stayed with its session, reload restored the other project, and Back from Settings restored the Library route at 390 × 844. Refreshing an empty search returned to the empty state.

Closing the socket on send produced exactly one send request. Reconnection subscribed again, checked delivery with the original message ID and fetched the transcript. The unknown result showed Unconfirmed. Terminal subscription and resize requests used sequences 2 through 8. The grid settled at 114 × 40, 67 × 33, 49 × 45 and back to 114 × 40. These measurements cover browser requests. No physical PTY was exercised. The final change for removal of the last terminal was verified in the Rune runtime after this browser run.
