# RCSTalk

**A native, lightweight portable Windows client for your phone's SMS and RCS, in small windows inspired by Google Talk.**

**Current version: v0.1.43** · [Download for Windows](https://github.com/guilamu/rcstalk/releases/latest) (portable .exe) · [Linux](#linux-experimental) (experimental)

![RCSTalk: conversation list, a conversation, a separate group window, a new conversation and an alert](captures/rcstalk.png)

RCSTalk is a native, lightweight portable Windows client for the texts on your Android phone. It talks to
Google Messages the same way [messages.google.com](https://messages.google.com/web) does,
so your phone stays the relay. But instead of a browser tab, you get a narrow contact
list and one small window per conversation.

## Why

Google Talk (2005–2015) got something right that most messaging apps have since lost: a
compact list on the side of the screen and a small window for each conversation. It gave
you all the information you need with almost no visual clutter, and it stayed out of
the way of your actual work. RCSTalk is a nostalgic take on that layout, applied to SMS
and RCS:

- **Small footprint on screen.** The list is 280 px wide. Conversations open in place
  or each in its own window, which you can resize, move or pin on top.
- **Small footprint on the machine.** It is a single native executable written in Rust:
  no browser engine, no Electron. At rest it uses about **30 MB of memory**, a dozen
  threads and no CPU (everything is driven by events).
- **Nothing more than you need.** The UI has no menu bar, no sidebar and no stories. It
  shows names, messages and a reply box.

## Features

- Conversation list with search (names, last messages, numbers; accents do not matter), unread
  messages in bold, and "Typing…" indicators.
  The list updates live and shows the last known list instantly at startup.
- Conversations **pinned on your phone** stay at the top, and the filter button shows only the
  **unread** ones.
- Conversations in the main window or **one window per conversation** (Google Talk
  style), with a pin button to keep a window on top. Right-click a conversation in the list
  to open it in its own window, pinned on top if you like; pinned windows come back where you
  left them.
- **One-time codes**: a received verification code shows in large digits at the bottom of its
  message, with a Copy button (also in the alert). Email addresses and phone numbers in
  messages are copied with a click.
- **Appointments**: a received message that announces one ("Your appointment is on Tuesday, January 5 at
  2:30 PM") gets an "Add to calendar" button with the date it understood. It opens Google Calendar with
  everything filled in, or an .ics file for another calendar app (Settings). When in doubt, there is no button.
- The main window can stay on top too (pin button, Settings, or "Always on top" in the
  title bar menu).
- Day separators and message times, sender names in groups, and selectable text.
  Older messages load on demand.
- **Reactions** and **quoted replies**: right-click a message to react or reply to it (RCS
  conversations only). A click on a quote goes to the original message.
- Messages can have **several lines** (Shift+Enter). Texts, images and files show up as soon as you send
  them, and one that could not be sent says why, with "Retry" and "Edit" (or "Remove") under it.
- **Keyboard**: Ctrl+N starts a new conversation, Escape goes back to the list and keeps your draft.
- Reading further up? New messages do not move the view: a "↓" button takes you back down, with a dot
  when something new has arrived.
- **Images** are shown as thumbnails. **Files** can be opened or saved. **Links** are
  clickable. You can **send files** with the paper clip, drop them on the conversation, or
  paste an image with Ctrl+V (you confirm before anything dropped or pasted is sent).
- **Right-click menus**: copy the selected part of a message, the whole message or its links,
  search the web for the selection, or forward the message (you pick the conversation, the text
  waits in its reply box). Images can be copied. In the list: mark as read, copy the number.
- **Tidy up from the PC**: right-click a conversation to archive, delete or block it, or a message to
  delete it. Your phone does it, and RCSTalk asks before deleting or blocking.
- **Search in a conversation** with Ctrl+F or the magnifier: matches are outlined, the arrows
  go from one to the next, and "Search older messages" keeps looking further back.
- **New conversation**: search your phone's contacts by name or number.
- **Alerts** for new messages in the corner of the screen, with a reply box. They also
  play a sound and flash the taskbar, and each of these can be turned off.
- **Quiet when you need it**: "Do not disturb" for an hour, until 8 AM or until you turn it off (icon
  menu, Settings), no alerts while a program is full screen, and alerts muted for a single
  conversation (right-click it in the list).
- **Notification area icon** with an unread badge. Its menu lists recent conversations
  and has a "Mark all as read" command. RCSTalk can start with Windows, hidden near the
  clock. The main window can also stay out of the taskbar: minimizing it then hides it,
  and the icon brings it back.
- **One-click updates** (from v0.1.26): RCSTalk asks GitHub once a day whether a newer version exists,
  and shows a line above the list if so. Its "Update" button downloads that version from GitHub,
  replaces `rcstalk.exe` and restarts RCSTalk. Nothing is downloaded without your click, and you can
  turn the check off.
- Light, dark or system theme. Interface in English, French and Spanish.

<details>
<summary>All views, light and dark</summary>

![All views, light theme](captures/rcstalk-light.png)
![All views, dark theme](captures/rcstalk-dark.png)

</details>

## How it works

1. **Pair with your phone.** RCSTalk opens a Google sign-in window, then shows an emoji
   to tap on your phone, as Messages for web does. (Google removed QR-code pairing in
   2026.)
2. Your phone keeps sending and receiving the messages. RCSTalk shows them and sends
   your replies through it, end to end over Google's Messages for web protocol.
3. The session is stored in `%APPDATA%\RCSTalk`, **encrypted with Windows DPAPI**, so
   only your Windows account on this PC can read it. The cached conversation list is
   encrypted the same way. A small plain-text `session.log` records when the session
   connects or ends, and why. It contains no messages, cookies or tokens.
4. Google's sign-in cookies expire after a few hours. The sign-in window keeps its own
   browser profile in `%LOCALAPPDATA%\RCSTalk\WebView2`, so RCSTalk can renew them in the
   background, without pairing again. "Unpair" deletes this profile.

The protocol comes from the [`gmessages-proto`](https://crates.io/crates/gmessages-proto)
library. RCSTalk uses a lightly modified copy in `vendor/`, which adds the BotGuard
token Google has required since December 2026 (adapted from
[mautrix-gmessages](https://github.com/mautrix/gmessages)). The UI is built with
[Slint](https://slint.dev) and uses its software renderer.

**Received files are never run.** A file can only be opened if its type is an image,
video, audio, PDF or plain text, and its extension comes from that type, never from the
sender's file name. Anything else can only be saved.

## Install

### Windows

RCSTalk is a **portable executable**: a single `rcstalk.exe` with no installer and no
administrator rights needed.

1. Download the zip from the [latest release](https://github.com/guilamu/rcstalk/releases/latest).
2. Extract `rcstalk.exe` anywhere, for example to a USB stick or a folder of your choice.
3. Run it.

It needs Windows 10 or 11 and the Microsoft Edge WebView2 runtime, which comes with
Windows 11 and is only used to sign in to Google and to renew that sign-in. Windows SmartScreen may warn
about an unsigned executable: choose "More info", then "Run anyway".

### Linux (experimental)

The Linux version is **experimental**. It was started by [@alexcarman](https://github.com/alexcarman), who tests it on
Ubuntu, Fedora, Linux Mint, Omarchy and CachyOS: the author of RCSTalk does not use Linux. Please say which
distribution and desktop you use when you [report a problem](https://github.com/guilamu/rcstalk/issues).

1. Download `rcstalk-…-x86_64.AppImage` and `install.sh` from the
   [latest release](https://github.com/guilamu/rcstalk/releases/latest), into the same folder. A version can come out for
   Windows first: the latest one may not have them.
2. In a terminal, in that folder: `sh install.sh`

`install.sh` copies RCSTalk to `~/.local/bin/rcstalk` and adds it to your applications menu. If system packages are
missing, it shows the command that installs them and asks before running it. You can also do without it: install the
packages below, make the AppImage executable (`chmod +x rcstalk-*.AppImage`) and run it.

It needs a 64-bit Intel or AMD PC, glibc 2.39 or later (Ubuntu 24.04, Debian 13, Fedora 40 or newer), an X11
session or XWayland, libxkbcommon-x11, and WebKitGTK 4.1, only used to sign in to Google and to renew that sign-in:

| Distribution | Command |
| --- | --- |
| Debian, Ubuntu | `sudo apt install libwebkit2gtk-4.1-0 libxkbcommon-x11-0` |
| Fedora | `sudo dnf install webkit2gtk4.1 libxkbcommon-x11` |
| Arch | `sudo pacman -S webkit2gtk-4.1 libxkbcommon-x11 gst-plugins-good` |

AppImages also need `fuse3`, which most distributions already have.

Differences with Windows:

- GNOME shows no notification area icons without an extension such as
  [AppIndicator](https://extensions.gnome.org/extension/615/appindicator-support/). Without it, start RCSTalk
  again to bring back a window you closed.
- The session is encrypted (AES-256-GCM) with a key kept in `~/.config/RCSTalk/key`. Other accounts on the PC cannot
  read it, but unlike on Windows, someone who copies your whole home folder gets the key too.
- RCSTalk keeps its files in `~/.config/RCSTalk` and `~/.local/share/RCSTalk` (Google sign-in). Files you open are
  copied to `~/.cache/RCSTalk` and deleted the next time RCSTalk starts. To remove RCSTalk, run
  `sh install.sh --uninstall`, or without the installer, turn off "Launch when I log in" if you enabled it and delete
  the AppImage. Then delete those three folders.

### Check your download

Since v0.1.3, GitHub Actions builds each release from the source in this repository. To check that
your download is one of those builds, use the [GitHub CLI](https://cli.github.com):

```
gh attestation verify rcstalk-0.1.18-windows-x64.zip --repo guilamu/rcstalk
```

### Files and removal

On Windows, RCSTalk keeps its settings, encrypted session and session log in `%APPDATA%\RCSTalk`, and
its Google sign-in in `%LOCALAPPDATA%\RCSTalk`. Files you open are copied to `%TEMP%\RCSTalk`;
from v0.1.4, these copies are deleted the next time RCSTalk starts. To remove RCSTalk, turn off
"Launch at Windows startup" if you enabled it, then delete `rcstalk.exe` and those three folders.

## Build

Requires Windows 10 or 11, [Rust](https://rustup.rs) and the MSVC build tools.

```
cargo build --release
```

On Linux, it takes Rust and the WebKitGTK 4.1 development files (`libwebkit2gtk-4.1-dev` on Debian and Ubuntu).
`linux/make-appimage.sh` then packages the AppImage.

The executable is `target/release/rcstalk.exe`, about 22 MB. The
release build uses full LTO and takes a few minutes. A demo mode with fictitious data
(no phone needed) produced the screenshots:

```
rcstalk --demo [--dark] [--no-taskbar] [--shots <folder>]
```

## Changelog

### 0.1.43 (2027-01-02)

**Added**

- A lock next to the time of end-to-end encrypted messages (RCS), as in Google Messages.

**Fixed**

- ❤️, ♥️ and ☺️ are now in color with every system font: some made them white in messages and in the "React" menu.
  Reported by [@alexcarman](https://github.com/alexcarman).

### 0.1.42 (2027-01-02)

**Fixed**

- Pairing: after signing in to Google, the phone could be asked twice, with two different emoji. The sign-in window no
  longer starts a pairing of its own. Reported by [@alexcarman](https://github.com/alexcarman).

### 0.1.41 (2027-01-02)

**Added**

- First experimental [Linux version](https://github.com/guilamu/rcstalk#linux-experimental), started and tested by
  [@alexcarman](https://github.com/alexcarman).

**Changed**

- Smaller program: about 22 MB instead of 24 MB, with the same features, speed and memory use.

### 0.1.40 (2027-01-01)

**Changed**

- Emoji now look the same as on an Android phone and in Google Messages for web: RCSTalk comes with Google's
  [Noto emoji](https://github.com/googlefonts/noto-emoji) instead of using those of Windows. The program grows by about
  5 MB.
- Reactions are larger, and sit on the edge of the message, as in Google Messages.

### 0.1.39 (2026-12-31)

**Fixed**

- A photomoji (a reaction made from a picture) showed a long series of letters and digits under the message. It is
  no longer shown: the picture stays on the phone, which does not send it. Google Messages for web does the same.

### 0.1.38 (2026-12-29)

**Added**

- Settings: "Check now" looks for a new version right away, even if the daily check is off.

**Fixed**

- When the Google sign-in cannot be renewed (no network, for instance), RCSTalk now keeps trying every 15 minutes, and
  after sleep, instead of asking you to sign in once and for all.
- Files waiting to be sent and the message you were replying to are kept when you leave a conversation. A file is now
  sent as a reply when you had started one.
- "Search the web" gives back everything you had copied: image, files, formatting, and not only text.
- One-time codes you copy are no longer kept in the Windows clipboard history, nor synced to your other devices.
- Saving a file over another one no longer damages the old one if the disk is full or unplugged.
- "New conversation": a late answer from the phone no longer replaces what you are doing.
- A conversation marked as read becomes unread again if the phone refuses.
- Unpairing from the phone also deletes the Google sign-in kept on this PC.
- "Open in a separate window" reopens the window you had just closed, instead of the main window.
- The monochrome icon follows the taskbar when it changes between light and dark.

### 0.1.37 (2026-12-29)

**Fixed**

- Messages could be refused for several minutes, while new ones still came in, each time the Google sign-in expired
  (`HTTP 401 SESSION_COOKIE_INVALID` under the message). The sign-in is now renewed at the first refusal, and the message
  is sent by itself afterwards. If that takes more than five minutes, or if you must sign in, it is marked as not sent.
- The Google sign-in window could close after about 40 seconds, while you were still typing your password.
- A reply started in the on-screen alert could go to someone else if another message arrived just then. The alert now
  stays on its conversation as soon as you click in it, and an unfinished reply follows you into the conversation.
- A message that could not be sent no longer replaces the conversation you are using: an alert tells you, and opens it
  when clicked.
- A server that stops answering no longer blocks RCSTalk: every request now has a time limit.
- The connection to the phone and the list of conversations are asked for again when the first attempt fails, for
  instance when the PC starts before the network is ready.
- An update from the phone that cannot be read is no longer lost silently: conversations are read again.
- "Add to calendar": a number of guests, a room or a street number is no longer taken for the time ("table for 2 at
  8pm").

### 0.1.36 (2026-12-27)

**Fixed**

- RCSTalk could ask to sign in to Google again after a laptop had been asleep. Renewing the sign-in in the background
  was tried only once, and gave up if the Wi-Fi was not back yet or if the PC went to sleep meanwhile. It is now tried
  several times, and again when the PC wakes up. You are asked to sign in only if Google requires it or if every
  attempt fails.
- A Google page that failed to load is no longer mistaken for a sign-in request or a successful renewal.
  `session.log` now tells these cases apart.

### 0.1.35 (2026-12-25)

**Added**

- "Add to calendar" under received messages that announce an appointment, in English, French or Spanish. The title,
  date, time, address and full text are filled in, in Google Calendar or in an .ics file (Settings, "Calendar").
  Appointments last one hour unless the message says otherwise. Messages are read on your PC only: nothing goes to
  Google until you click.

### 0.1.34 (2026-12-24)

**Fixed**

- The confirmation shown before deleting or blocking a conversation filled half of the window, with stretched
  buttons. It now takes only the height it needs, and so do the question before deleting a message and the
  line shown after archiving.

### 0.1.33 (2026-12-24)

**Added**

- Right-click a conversation in the list to archive it, delete it or block its sender. Archiving can be undone
  for ten seconds. A deleted conversation goes to the trash of your phone.
- Right-click a message, an image or a file to delete it from your phone.
- RCSTalk asks for confirmation before deleting or blocking. Escape cancels.

**Fixed**

- A conversation archived or deleted while the list was loading could come back in the list.

### 0.1.32 (2026-12-24)

**Added**

- Images and files show up in the conversation as soon as you send them. One that could not be sent stays
  there with the reason, "Retry" and "Remove". A large file no longer holds back the texts written after it.
- "Retry" also works for a single image or file that your phone could not send.
- Ctrl+N starts a new conversation, from any RCSTalk window. Escape closes the search, the reply or the file
  waiting for confirmation, then goes back to the list. Your draft is kept.
- Conversations in their own window show when the connection to the phone is lost.

**Fixed**

- The alert for a new message took the keyboard focus for a moment, which could swallow a key typed in
  another program. It now appears without taking it.

### 0.1.31 (2026-12-24)

**Fixed**

- Three-digit codes ("376 is your code") had no Copy button. They now get one when the sentence names the
  number as the code, so "120 minutes" or "150 points" still do not.

### 0.1.30 (2026-12-24)

**Added**

- Conversations pinned on your phone stay at the top of the list, with a pin next to the time.
- A filter button next to the search field shows only unread conversations.
- A message with nothing to show now says why: MMS still waiting on your phone, failed download, expired or
  deleted message, content that RCSTalk cannot show. It used to leave an empty space. An MMS with only a
  subject shows its subject.

**Fixed**

- A message deleted on your phone stayed in an open conversation. It now disappears, along with its alert
  and its code button, even if it was deleted while RCSTalk was disconnected.

### 0.1.29 (2026-12-24)

**Added**

- "Do not disturb", in the menu of the icon near the clock (for 1 hour, until 8 AM, or until you turn it off)
  and in Settings. No alert, sound or flashing meanwhile; messages still arrive in the list.
- No alerts while a program is full screen. You can turn this off in Settings.
- Right-click a conversation in the list to mute its alerts. This only affects RCSTalk, not your phone.
- When Messages is opened in another browser, RCSTalk says so and shows a "Use here" button. New messages
  no longer reach RCSTalk until you click it or send something from RCSTalk.

**Changed**

- RCSTalk no longer takes the connection back from the other browser by itself.
- After the PC wakes up, RCSTalk reconnects within seconds and reloads the list and the open
  conversations. It also reloads them after a connection loss of more than a minute.

**Fixed**

- The window could freeze on its last image when Settings was opened soon after launch, for example with
  "Loading conversations…" still at the bottom. RCSTalk kept running behind it.
- "Connection lost" could stay at the bottom of the list after a short interruption.
- A conversation read during an interruption could stay unread on the phone.

### 0.1.28 (2026-12-24)

**Added**

- Messages on several lines: Shift+Enter starts a new line, Enter still sends. The reply box grows
  with the text, up to six lines. Pasted and forwarded texts keep their lines.
- Reply to a message, with its quote, from its right-click menu. Escape or the cross gives up.
- React to a message with 👍 ❤️ 😂 😮 😥 😠 or 👎 from the same menu, change your reaction or remove it.
  Replies and reactions are offered in RCS conversations only.
- Drop files on a conversation to send them. "Send" and "Cancel" wait for your answer first.

**Changed**

- A message you send appears at once, marked "Sending…", instead of when the phone sends it back.
- A message that could not be sent stays in the conversation with the reason, "Retry" and "Edit".
  Until now its text went back to the reply box.
- The "Update" button is smaller: it filled the whole height of its line.

### 0.1.27 (2026-12-24)

**Added**

- Reactions are shown under the message.
- Replies show the message they quote. Click the quote to go to that message, if it is loaded.
- All the attachments of a message are shown. Until now only the first one was, without a word about
  the others.
- "↓" button to go back to the latest messages, with a dot when new ones have arrived.

**Changed**

- The conversation no longer jumps to the bottom when a message arrives, or when the connection comes
  back, while you are reading further up.
- Search in the list ignores accents and finds phone numbers, however they are written (06 12… finds
  +33 6 12…). The same goes for numbers in "New conversation".

**Fixed**

- RCSTalk could unpair your phone after Google had refused its sign-in three times, even days apart
  and with working connections in between.
- An old message that changes on the phone (a reaction, for example) no longer triggers a new alert,
  nor appears alone at the top of the conversation.

### 0.1.26 (2026-12-24)

**Added**

- "Update" button next to the notice of a new version, and in the menu of the notification area icon.
  One click downloads the new version from GitHub, replaces `rcstalk.exe` and restarts RCSTalk. If a
  message is not finished or still being sent, RCSTalk waits for you to click "Restart". Clicking the
  version number still opens its page on GitHub.

### 0.1.25 (2026-12-22)

**Fixed**

- The save arrow on a file you sent was hard to see against the bubble color.

### 0.1.24 (2026-12-22)

**Fixed**

- Stray pixels at the left edge of the double tick.
- The time no longer touches the end of the text in short messages.

### 0.1.23 (2026-12-22)

**Changed**

- The time and the sent / delivered / read ticks are inside the message bubble, at the bottom right,
  and the ticks are smaller. On a picture without text, the time is shown on the picture.

### 0.1.22 (2026-12-22)

**Changed**

- Right-click menus are dark when the app is dark (they stayed white). They follow the theme chosen
  in Settings, or Windows. Needs Windows 10 version 1903 or later.

### 0.1.21 (2026-12-22)

**Added**

- Right-click a message: copy the selected text, the whole message or its links, search the web
  (Google) for the selection, or forward the message. Forwarding shows the conversation list; the
  one you pick gets the text in its reply box, and nothing is sent until you press Enter.
- Right-click an image or a file: open it, copy the image, or save it.
- Right-click a conversation in the list: mark it as read without opening it, or copy its number.

### 0.1.20 (2026-12-22)

**Added**

- One-time codes can be copied straight from the conversation list: when the latest message
  received contains a code, a small button shows it at the end of the line. One click copies it
  and marks the message as read. The button goes away after 30 minutes.

### 0.1.19 (2026-12-22)

**Changed**

- New top bar: a rounded search field lined up with the avatars, with a magnifier and a cross
  (or Esc) to clear it, and finer icons. "New conversation" stands out in the accent color.
- Smaller program: about 17 MB instead of 23.5 MB, with the same features, speed and memory use.
- The conversation list only updates the rows that changed.

**Fixed**

- The right-click menu of the search field (Undo, Cut, Paste…) is now translated.

### 0.1.18 (2026-12-21)

**Changed**

- Demo mode only: more sample content (a one-time code, contact details to copy), and
  `--video FOLDER` saves the views used for the presentation video. Nothing changes for
  everyday use.

### 0.1.17 (2026-12-21)

**Fixed**

- The bottom of the status circles was cut flat with Windows display scaling (125 % and
  others). The icons now have a small margin and keep their round shape.

### 0.1.16 (2026-12-21)

**Fixed**

- Status icons are back to the design of the rendering test: the circle behind keeps its
  check again. They are 15 px high and drawn at whole-pixel sizes, which keeps them sharp.

### 0.1.15 (2026-12-21)

**Fixed**

- Status icons are smaller (the height of the time), and the double icons no longer show a
  stray dot on the left: the circle behind no longer carries its own check.

### 0.1.14 (2026-12-21)

**Changed**

- New status icons, easier to tell apart: a circled check when sent, two overlapping circled
  checks when delivered, two filled circles when read.

### 0.1.13 (2026-12-20)

**Added**

- Your messages show their status next to the time: one check when sent, two checks when
  delivered, two bright checks when read. "Read" only appears if the other person shares read
  receipts (RCS); for SMS, delivery reports depend on the carrier.

### 0.1.12 (2026-12-20)

**Added**

- Search in a conversation: Ctrl+F or the magnifier in its header. Matching messages are
  outlined, "2 of 5" counts from the newest, the arrows (or Enter and Shift+Enter) move between
  matches, and Escape closes the search. Accents and capitals are ignored. When nothing more is
  found in the loaded messages, "Search older messages" loads earlier ones until it finds the
  next match (up to 1,000 messages at a time). Google Messages offers no search on the phone,
  so only this conversation is searched.

### 0.1.11 (2026-12-20)

**Added**

- Pasting an image with Ctrl+V no longer sends it right away: a preview appears above the message
  field, with Send and Cancel.
- Copying a one-time code from the alert also marks the message as read (on the phone too) and
  closes the alert.

**Fixed**

- A conversation read while the connection was down was never marked as read on the phone.
- When two messages failed to send in a row, the second one was lost. Failed text now goes back
  into the message field, before anything already typed.
- After unpairing, a late answer from the old phone could bring back one of its conversations.
- If a conversation could not be loaded, it stayed empty with no explanation; the error now shows
  in the conversation.
- Messages kept in memory (0.1.8) grew without limit and kept messages deleted on the phone.
- A web link following a false start ("www." alone) was not clickable.
- "+33 (0)1 23 45 67 89" was copied as +330123456789; it is now +33123456789.
- Portrait photos could appear sideways (EXIF orientation is now applied).
- An image announcing huge dimensions is refused before decoding, instead of filling memory.
- Attachments named after a reserved Windows name (CON, NUL, COM1…) are renamed.
- Copies of opened attachments are also deleted when quitting and when unpairing, not only at
  startup.
- A conversation window closed while minimized reopened tiny.

### 0.1.10 (2026-12-20)

**Fixed**

- A conversation opened once in a separate window (right-click) kept opening in a window for
  ten minutes after that window was closed. It now goes back to the main window, draft
  included. Pinned conversations still reopen in their own window, as intended.

### 0.1.9 (2026-12-20)

**Fixed**

- Opening a conversation briefly showed its oldest messages, then jumped to the newest (since
  0.1.8). It now opens directly at the bottom.
- When the phone answered, the whole conversation was rebuilt and flickered, even with nothing
  new. Only new or changed messages are applied now.

### 0.1.8 (2026-12-20)

**Changed**

- Conversations open instantly. The most recent ones are loaded in the background after
  connecting, and a conversation you have already opened keeps its last messages in memory. The
  phone still refreshes the view right after. Nothing is written to disk.

### 0.1.7 (2026-12-20)

**Changed**

- One-time codes now sit in the bubble itself: the code in large digits ("426 980") at the
  bottom of the message, with a Copy button that briefly turns into "Copied".

**Added**

- Email addresses and phone numbers in messages can be clicked to copy them (phone numbers
  without spaces, dots or dashes). "Copied: …" shows below the conversation for two seconds.

### 0.1.6 (2026-12-20)

**Added**

- Right-click a conversation in the list to open it in a separate window, or in a window kept
  on top, even when conversations open in the main window. A button in the conversation header
  does the same.
- Windows kept on top remember their place and size, and reopen at the next launch if they were
  open.
- The main window can be kept on top: pin button next to Settings, option in Settings, or
  "Always on top" in the title bar menu (right-click the title, or Alt+Space). Conversation
  windows have it too.
- Received one-time codes (verification, sign-in, 2FA) get a button that copies the code, under
  the message and in the alert.

### 0.1.5 (2026-12-19)

**Added**

- RCSTalk tells you when a new version is available, above the conversation list and in the menu of
  the notification area icon. A click opens its page on GitHub. It checks once a day, downloads and
  installs nothing, and can be turned off in Settings.

### 0.1.4 (2026-12-19)

**Fixed**

- Copies of the files you open stayed in `%TEMP%\RCSTalk`. They are now deleted the next time
  RCSTalk starts. To keep a file, or edit it, save it first.

### 0.1.3 (2026-12-19)

**Changed**

- Releases are now built by GitHub Actions from the source in this repository, with an
  attestation that lets anyone check where a download comes from.

**Fixed**

- RCSTalk did not start on PCs without the Microsoft Visual C++ runtime (`VCRUNTIME140.dll`).
  The runtime is now included in `rcstalk.exe`.

### 0.1.2 (2026-12-19)

**Changed**

- The sign-in window now keeps its browser profile on this PC, in
  `%LOCALAPPDATA%\RCSTalk\WebView2`, instead of browsing privately. "Unpair" deletes it.

**Fixed**

- RCSTalk asked to pair again after a few hours, because Google's sign-in cookies had
  expired. It now renews them in the background and keeps the pairing. If Google insists on
  a new sign-in, RCSTalk asks only for that, without the emoji step.
- Large gaps below each message in conversations shorter than the window.

### 0.1.1 (2026-12-18)

**Added**

- `session.log` in `%APPDATA%\RCSTalk` records when the session connects or ends, and why,
  to explain unexpected requests to pair again. It contains no messages, cookies or tokens.
- `--no-taskbar` option for the demo mode.
- License file of the bundled `gmessages-proto` library in the source.

**Changed**

- With "Hide from the taskbar" turned on, minimizing the main window hides it. The icon
  near the clock brings it back.

**Fixed**

- With "Hide from the taskbar" turned on, the main window had a small red close button and
  no icon, minimize or maximize buttons. It now keeps its normal title bar.
- "Hide from the taskbar" was ignored at startup, until the window was hidden and shown
  again.

### 0.1.0 (2026-12-18)

First public release.

- Pairing through your Google account, with an encrypted session.
- Conversation list with search, unread messages and "Typing…" indicators.
- Conversations in the main window or in separate windows, which can be pinned on top.
- Images, files and clickable links. Files are sent with the paper clip, images pasted with
  Ctrl+V.
- New conversations from the phone's contacts.
- Alerts with a reply box, and a notification area icon with recent conversations and
  "Mark all as read".
- Light, dark and system themes. Interface in English, French and Spanish.

## Code signing policy

Releases are not signed yet. The plan is to apply for free code signing provided by
[SignPath.io](https://signpath.io), certificate by [SignPath Foundation](https://signpath.org).

- Committer, reviewer and approver: [guilamu](https://github.com/guilamu)
- [Privacy policy](PRIVACY.md)

## Status and disclaimer

RCSTalk is an early, personal project (v0.1.27). It relies on an unofficial,
reverse-engineered protocol that Google may change at any time. It is **not affiliated
with or endorsed by Google**. Google Talk, Google Messages and Android are trademarks
of Google LLC. Use at your own risk.

## License

[AGPL-3.0](https://www.gnu.org/licenses/agpl-3.0.html), like the `gmessages-proto`
library it builds on.

The icons above the conversation list come from [Tabler Icons](https://tabler.io/icons) (MIT License).

The emoji come from [Noto Emoji](https://github.com/googlefonts/noto-emoji), Copyright 2022 Google Inc.
([SIL Open Font License 1.1](ui/fonts/LICENSE)). The font in `ui/fonts` holds the same drawings in a smaller size.
