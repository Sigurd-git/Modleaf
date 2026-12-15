# WeChat receive-window observer

This macOS adapter turns one freshly shown WeChat file receive panel into one
candidate attachment lookup. It supports the Simplified Chinese main conversation
layout in the Tencent-signed WeChat 4.2.0 build 270416. Other layouts, versions,
missing permissions, duplicate matching cards, and ambiguous windows all leave
the normal WeChat controls available.

## Host integration

1. On the macOS UI thread, use `trusted()` to check the existing Accessibility
   grant. Only call `request_permission()` in response to an explicit user
   action. Observation itself never prompts. Create `Observer::new()` for
   文件传输助手, or use `Observer::for_chat(exact_title)` after the user has
   explicitly selected a conversation. `bind_chat` changes the title and
   invalidates an outstanding hit.
2. While the feature is enabled, call `poll()` every 180–250 ms. Keep the
   `Observer` and each `Hit` on that thread. A hit carries the exact displayed
   filename and size, the bound title, and the native window number. Copy
   only the needed fields into an off-thread job. A missing hit leaves the
   interface unchanged. The first encounter with an unsupported running
   signature or build can return an error.
3. Resolve a unique account and conversation archive entry, restore it under
   the host's own destination safety policy, and verify the restored bytes and
   integrity hash. Displayed sizes can be rounded. The title is a display
   string, and Accessibility does not expose a stable account, conversation,
   or message ID through this adapter. Ambiguous titles, accounts, or archive
   matches require the host's manual route.
4. After successful verification, optionally call `still_focused(&hit)` and
   then `dismiss_verified(&hit)` on the same observer and UI thread. Dismissal
   independently rechecks the running signature, foreground process, native
   window, originating conversation, panel metadata, and standard enabled
   close button. A successful return indicates Accessibility acknowledged the
   close press. A failed check leaves the panel alone. Never use that return
   value as evidence of file restoration.

## Detection boundaries

- The observer establishes a foreground baseline of the bound main chat and
  records the process's Core Graphics window IDs, including hidden windows.
  It matches a new visible ID to a unique focused Accessibility window by
  geometry. Independent Accessibility history allows its window list to lead
  the Core Graphics transition by one sample. An earlier focused or reused
  window is rejected. During an animation, a single incomplete AX sample may
  record a CG window birth while the same process is still foreground. It
  cannot renew the chat baseline or trigger a request. A second incomplete
  sample, missing source or foreground change invalidates the transition.
- Detection reads file card labels only after a new receive panel is
  identified. It restricts card checks to the prior main conversation's
  message area and requires exactly one visible match for the filename and
  displayed size. A missed or unknown transition leaves the original prompt
  intact. The observer infers the card action from the UI transition and has
  no direct record of mouse clicks.
- No key, pointer event, screen image, input field, background conversation,
  or on-disk WeChat data is monitored. The crate does not log names, titles,
  or card text. Its only action is the validated receive window's close
  button after host verification. It does not invoke Receive or fetch files.
- Builds outside macOS return unsupported. Automated unit tests exercise
  format parsing and simulated observation history without opening WeChat.
  Real window behavior is a separate integration check.
