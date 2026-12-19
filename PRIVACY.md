# Privacy policy

RCSTalk has no server, no telemetry, no analytics and no ads. Its author receives no data from it.

## What RCSTalk sends, and to whom

RCSTalk communicates only with Google's servers, to sign you in, pair with your phone, and send and
receive your messages and files. Google handles this data under its own
[privacy policy](https://policies.google.com/privacy). The sign-in window uses Microsoft Edge
WebView2, which is covered by
[Microsoft's privacy statement](https://privacy.microsoft.com/privacystatement).

If you click a link in a message, it opens in your default browser.

## What RCSTalk keeps on your PC

- In `%APPDATA%\RCSTalk`: your settings, the session and the cached conversation list (both encrypted
  with Windows DPAPI), and a plain-text `session.log` that contains no messages, cookies or tokens.
- In `%LOCALAPPDATA%\RCSTalk`: the browser profile of the Google sign-in window, including its cookies.
- In `%TEMP%\RCSTalk`: temporary copies of files you open from a conversation. From
  v0.1.4, they are deleted the next time RCSTalk starts.

## How to delete it

"Unpair" in the app deletes the Google sign-in profile. To remove everything, follow the
[instructions in the README](README.md#install).

Questions: https://github.com/guilamu/rcstalk/issues
