# WeChat receive-window observer

This macOS adapter turns one freshly shown WeChat file receive panel into one
candidate attachment lookup. It supports the Simplified Chinese main conversation
layout in the Tencent-signed WeChat 4.2.0 build 270416. Other layouts, versions,
missing permissions, duplicate matching cards, and ambiguous windows all leave
the normal WeChat controls available.

## Host integration

1. On the macOS UI thread, use `trusted()` to check the existing Accessibility
   grant. Only call `request_permission()` in response to an explicit user
   action. Create `Observer::for_chats(&titles)` with the user's explicit
   allowlist of exact titles, or `Observer::for_chat(exact_title)` for
   single-chat mode. The desktop host starts with an empty list and observation
   off. Changing the scope invalidates any outstanding hit.
2. While the feature is enabled, call `poll()` every 180–250 ms. Keep the
   `Observer` and each `Hit` on that thread. A hit carries the exact displayed
   filename and size, the bound title, and the native window number. Copy
   only the needed fields into an off-thread job. Call `suspend()` to detach
   the tap during unrelated work or modal dialogs. A missing hit leaves the
   interface unchanged. The first encounter with an unsupported running
   signature or build can return an error.
3. Keep polling suspended while resolving a hit. Check `still_focused(&hit)`
   before connecting and again before downloading the file body. The host
   checks local provenance, all archive profiles, the account directory,
   alternate filenames, size rounding, existing files and user permissions.
   The observer cannot expose stable account, chat or message IDs. An unknown
   duplicate or identically titled chat may still be indistinguishable.
4. After verified restoration, check `still_focused(&hit)` again, then call
   `dismiss_verified(&hit)` on the same observer and UI thread. Dismissal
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
  intact. The receive checks reacquire both the title and message list from
  the live main window, since another chat may reuse that window.
- After recognizing an allowed foreground chat, the observer attaches a
  passive left-button-down tap scoped to that signed WeChat process. Only the
  most recent point and timestamp are used, in memory, for up to a second.
  The click must precede the new window and land inside the visible bounds of
  the matching bubble. The point is discarded on claim. Another WeChat click
  invalidates the in-flight request. Loss of focus, a disabled tap, or a
  conversation change cannot start a new request from an old hit.
- No keyboard input, pointer motion, screen captures or input fields are
  requested. The observer does not log coordinates, titles or filenames. It
  never invokes Receive or downloads anything. Its only action is pressing
  the validated close button after the host has verified the restored file.
- Builds outside macOS return unsupported. Automated unit tests exercise
  format parsing and simulated observation history without opening WeChat.
  Real window behavior is a separate integration check.
