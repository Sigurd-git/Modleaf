# WeChat receive-window observer

This macOS adapter turns one freshly shown WeChat file receive panel into one
candidate attachment lookup. It supports the Simplified Chinese main conversation
layout in the Tencent-signed WeChat 4.2.0 build 270416. Other layouts, versions,
missing permissions, duplicate matching cards, and ambiguous windows all leave
the normal WeChat controls available.

## Host integration

1. On the macOS UI thread, use `trusted()` to check the existing Accessibility
   grant. Only call `request_permission()` in response to an explicit user
   action. Create `Observer::new()` only after the user enables observation.
   This single opt-in covers every foreground main conversation. Destroy the
   observer on opt-out. Do not persist any pending hit.
2. While the feature is enabled, call `poll()` every 180–250 ms. Keep the
   `Observer` and each `Hit` on that thread. A hit carries the exact displayed
   filename, displayed size, minute, chat title and native window number. Copy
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
- With the feature enabled, `visible_cards()` reads the visible message list.
  It checks the live header and list before and after the read. Only a visible
  file card immediately below a timestamp separator can be enrolled. The host
  requires two equal samples and checks a local original before recording a
  keyed digest. Accessibility labels can contain text. The host discards
  unrelated labels and does not store chat text or upload the chat title.
- A local Quick Look transition can supply the on-disk name through
  `take_preview()`. This requires a fresh WeChat click on the exact visible
  card. It creates no download request and leaves the preview untouched.
- A receive panel requires a single visible matching card. Detection reacquires
  the original controls, filename, size and time. It ignores stale panels,
  replaced controls, other conversations and ambiguous timestamps. Missing
  evidence leaves the WeChat prompt intact.
- After recognizing a foreground chat, the observer attaches a
  passive left-button-down tap scoped to that signed WeChat process. Only the
  most recent point and timestamp are used, in memory, for up to a second.
  The click must precede the new window and land inside the visible bounds of
  the matching bubble. The point is discarded on claim. Another WeChat click
  invalidates the in-flight request. Loss of focus, a disabled tap, or a
  conversation change cannot start a new request from an old hit.
- The click observer does not request keyboard input, pointer motion, screen
  captures or input fields. It never logs coordinates, titles or filenames. It
  never invokes Receive or downloads anything. Its only action is pressing
  the validated close button after the host has verified the restored file.
- Builds outside macOS return unsupported. Automated unit tests exercise
  format parsing and simulated observation history without opening WeChat.
  Real window behavior is a separate integration check.

## Idle history lookup

The desktop host suspends the click observer before starting a search.
A separate worker checks for physical activity using idle durations, button
state and event counters. Automatic visits require the signed WeChat app to
already be in front. An explicit backfill may activate it. Keep the main window
available and keep local originals in place. Search windows and Finder can
become visible, and the pointer can move. The worker returns the pointer only
while its original user-input baseline still holds.

The combined search bar receives a generic extension. Filenames go only to a
verified search field on the new, separate history window. The adapter never
uses a conversation editor, enters text as keystrokes, opens a result, or uses
the clipboard. It selects a conversation result, checks the file label twice,
then uses the exact reveal-in-Finder menu item. A newly focused Finder window
must have one selected file URL matching the expected absolute path. If a
folder is already open or a check fails, no hit is issued. A user gesture stops
the visit. A window the user has taken over stays open.

The adapter supplies only ephemeral evidence. The archive engine rehashes
the file and checks the version, local account, all profiles, hard links and
consent before writing a keyed, device-local proof. This path cannot initiate
a transfer. The normal click observer requires a new baseline after a visit,
and explicitly rejects the adapter's own marked events.
