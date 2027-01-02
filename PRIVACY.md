# Privacy policy

RCSTalk has no server, no telemetry, no analytics and no ads. Its author receives no data from it.

## What RCSTalk sends, and to whom

RCSTalk communicates with Google's servers to sign you in, pair with your phone, and send and receive
your messages and files. Google handles this data under its own
[privacy policy](https://policies.google.com/privacy). The sign-in window uses Microsoft Edge
WebView2, which is covered by
[Microsoft's privacy statement](https://privacy.microsoft.com/privacystatement). On Linux, it uses the
WebKitGTK library of your system instead.

From v0.1.5, RCSTalk also asks GitHub, shortly after it starts and then once a day, which version is
the latest. GitHub sees your IP address and the name "RCSTalk", but no account, message or phone data.
You can turn this off in Settings ("Check for updates"). From v0.1.26, the "Update" button downloads
the new version from GitHub; nothing is downloaded until you click it. GitHub's
[privacy statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement)
applies.

If you click a link in a message, it opens in your default browser. If you select text in a message and
choose "Search the web", that text is sent to Google Search in your browser.

From v0.1.35, RCSTalk looks for appointments in received messages, on your PC only. If you click "Add to
calendar", it opens Google Calendar in your browser with the appointment and the full text of that message,
which Google then receives. If you choose ".ics file" in Settings, RCSTalk sends nothing: it opens a file in
your calendar app.

## What RCSTalk keeps on your PC

- In `%APPDATA%\RCSTalk`: your settings, the session and the cached conversation list (both encrypted
  with Windows DPAPI), and a plain-text `session.log` that contains no messages, cookies or tokens.
- In `%LOCALAPPDATA%\RCSTalk`: the browser profile of the Google sign-in window, including its cookies.
  During an update, also the downloaded version, deleted afterwards.
- In `%TEMP%\RCSTalk`: temporary copies of files you open from a conversation, and .ics files. From
  v0.1.4, they are deleted the next time RCSTalk starts.

On Linux, the same files are in `~/.config/RCSTalk` (the session and the conversation list are encrypted with a
key kept in the same folder), `~/.local/share/RCSTalk` and `~/.cache/RCSTalk`. Other accounts on the PC cannot
read these folders.

## How to delete it

"Unpair" in the app deletes the Google sign-in profile. To remove everything, follow the
[instructions in the README](README.md#install).

Questions: https://github.com/guilamu/rcstalk/issues
