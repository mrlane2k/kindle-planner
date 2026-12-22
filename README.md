# Planner for the Kindle Scribe Colorsoft

A standalone colour planner for a **jailbroken** Kindle Scribe Colorsoft: Day, Week and Month
views, read-only Microsoft 365 and Apple iCloud calendars, US holidays, typed tasks, and
handwriting in colour on every day and on a notes page for every meeting.

<p>
  <img src="docs/day.png" width="32%" alt="Day view: schedule, tasks and handwritten notes">
  <img src="docs/week.png" width="32%" alt="Week view">
  <img src="docs/month.png" width="32%" alt="Month view with work, personal and holiday events">
</p>
<p>
  <img src="docs/note.png" width="32%" alt="A meeting's notes page">
  <img src="docs/keyboard.png" width="32%" alt="Typing a task with the on-screen keyboard">
  <img src="docs/settings.png" width="32%" alt="Settings screen: accounts, holidays and iCloud calendar list">
</p>

*Screenshots are rendered on a computer with sample events.*

## ⚠️ Vibe coded. Use at your own risk.

**This whole project was vibe coded.** I described what I wanted and an AI (Claude) wrote the
code, the build scripts and this README. I have not reviewed it line by line and I am not
promising that anyone has.

- It has run on **exactly one device**: my Kindle Scribe Colorsoft on firmware 5.20.1.0.2. No
  other model or firmware has been tried.
- It needs a **jailbroken** Kindle. Jailbreaking is your own decision and your own risk.
- It runs **as root**, pauses the Kindle's own interface while it is open, and talks to the screen
  driver directly. If it goes wrong you may need to hold the power button to restart, and worse
  is possible.
- It stores **calendar sign-in details on the device** (see [Privacy](#privacy-and-security)).
  The safeguards described there were also written by the AI and have had no independent
  security review.
- There is **no warranty and no support**. It may break with any firmware update. Back up
  anything you care about before trying it.

If that list makes you uneasy, don't install it.

## What it does

- **Day, Week and Month** views; swipe left and right to move between dates.
- **Two calendars, read-only:** Microsoft 365 (shown in blue) and Apple iCloud (orange). The
  planner never creates, changes or deletes an event.
- **US holidays** (green), worked out on the device: the federal holidays plus Easter, Mother's
  and Father's Day, Halloween, Black Friday, Christmas Eve and New Year's Eve.
- **Handwriting in colour:** six ink colours, three tip sizes, a highlighter in four colours, an
  eraser and Undo. Every day has a writing area, and every meeting has its own notes pages.
- **Typed tasks** per day, with an on-screen keyboard.
- Dark lines on the Day screen mark the working day: 8:00 AM and 4:30 PM on weekdays unless you
  change them.

## Install

You need a jailbroken Kindle Scribe Colorsoft that can run scriptlets (`.sh` files in the
`documents` folder).

1. Get `Planner.sh` from the [latest release](https://github.com/mrlane2k/kindle-planner/releases/latest),
   or build it yourself (see [Build](#build)), which gives you `dist/Planner.sh`.
2. Connect the Kindle by USB and copy `Planner.sh` into its `documents` folder. That one file is
   everything: it unpacks the app to a `planner` folder at the top of the Kindle's storage the
   first time it runs.
3. Eject, then tap **Planner** in the Library.

**To remove it:** use Disconnect for both calendars on the Settings screen (that deletes the
saved sign-ins, which are not on USB storage), then delete `documents/Planner.sh` and the
`planner` folder. Your handwriting is in `planner/ink`.

## Using it

- A finger taps and swipes. The pen writes anywhere below the toolbar on the Day screen and on a
  meeting's notes.
- Tap an event to open its notes. They stay with the event if its time or title changes.
- Ink appears in black as you write and takes its colour when the pen rests. The screen's fast
  mode is black and white only, so this is how colour e-ink has to work.
- Tap **Highlight** again to change the highlighter's colour. Holding the pen's side button
  highlights whatever tool is chosen.
- The eraser removes whole strokes. The pen's eraser end works too.
- The **Workday** row on the Settings screen sets the working-day lines: the tick box turns
  them on or off, the day buttons choose which days get them, and - and + move the start and end
  times a quarter of an hour at a time. (The setting is `planner/workday.conf`, which can also be
  edited on a computer.)
- **Exit** returns to the Kindle. The planner also leaves after 20 idle minutes so the Kindle can
  sleep.

## Calendars

Events are fetched from two weeks back to three months ahead, on start and every 15 minutes
while the planner is open. The Kindle's Wi-Fi must be on.

**Microsoft 365.** Register an application in Microsoft Entra: single tenant, "Allow public
client flows" on, delegated Microsoft Graph permission `Calendars.Read` (your organisation may
need to grant consent). On the Settings screen choose Connect and enter the application
(client) ID and the tenant ID. The screen then shows a code: enter it at
microsoft.com/devicelogin on your phone. Your organisation may block device-code sign-in; that
is its decision and the planner does not work around it.

**Apple iCloud.** Create an app-specific password at account.apple.com (Sign-In and Security).
On the Settings screen choose Connect and enter your Apple Account email and that password.
Every calendar in the account is read; untick the ones you don't want on the Settings screen.

**Without typing on the Kindle.** The launcher puts a `calendars.conf.example` in the `planner`
folder. Fill it in on a computer, save it as `planner/calendars.conf`, and start Planner. It sets
up the accounts the file names, then deletes the file, because it holds the Apple password and
USB storage is readable by any computer. Deleting a file there does not scrub it; if that matters
to you, revoke the app-specific password afterwards and make a new one. Microsoft still needs
the code entered on your phone.

## Privacy and security

What the code is written to do. See the warning at the top about how much to trust that.

- Only read requests are sent to Microsoft and Apple.
- Every address contacted, redirects included, is checked against a short list of Microsoft or
  Apple servers. Sign-in tokens are never sent through a redirect.
- Sign-in details and the event cache are kept in `/var/local/planner-private`, readable by root
  only, not on the storage a computer sees over USB. **Anyone with root access to the jailbroken
  Kindle can read them.**
- Meeting titles appear on screen, and handwriting is stored on USB-visible storage. Use it with
  a work calendar only if your organisation allows that on a device like this.
- `planner/planner.log` records what happened but never event titles, tokens or passwords.
- Disconnect removes the sign-in from the Kindle. It does not revoke it at Microsoft or Apple.

## Troubleshooting

`planner/planner.log` on the Kindle records the screen that was found, every input device, and
the result of each sync.

- **Taps or ink land mirrored or rotated:** create `planner/input.conf` with the words that apply:
  ```
  touch swap mirror-x mirror-y
  pen swap mirror-x mirror-y
  display flip
  ```
- **Ink misbehaves:** the driver's low-latency pen mode is on by default; a line
  `display no-pen-mode` in `planner/input.conf` turns it off.
- **The Kindle's own interface does not come back:** hold the power button to restart.
- **"No network":** the Kindle's Wi-Fi was not connected. The planner tries again by itself
  within a few minutes, or tap Sync now.
- **Event titles show as `?`:** the built-in font covers Latin letters only.

## Build

```sh
cargo test                       # everything that can be checked on a computer
cargo run -- --shots shots/      # a PNG of every screen, with sample events
./build.sh                       # dist/Planner.sh and dist/Planner-<version>.zip
```

Releases are built by GitHub Actions (`.github/workflows/build.yml`) when a version tag is pushed.

`build.sh` needs Rust 1.97.1 with the `armv7-unknown-linux-musleabihf` target, Zig (used as the
ARM C compiler and linker) and Python 3. It has only been run on a Mac.

The app is one Rust program. `src/app.rs` is the whole interface and has no device code, which
is why it can be tested and rendered to PNG on a computer; `src/kindle.rs` connects it to the
screen (through [FBInk](https://github.com/NiLuJe/FBInk)), the pen and the touch panel.

## Not done

Shared or secondary Outlook calendars; event details beyond time and title; repeating tasks;
pinch or scroll; landscape; holidays for other countries; other scripts (the built-in font is
Latin only).

## Licence

This project's own code is under the **MIT licence**: see [`LICENSE`](LICENSE). It comes with no
warranty of any kind.

It includes other people's work under their own licences:

- **FBInk** (`third_party/FBInk`) is GPL-3.0-or-later. The Kindle binary contains it, so a built
  `Planner.sh` or release zip is distributed under the GPL
  ([`LICENSE-GPL-3.0.txt`](LICENSE-GPL-3.0.txt)). The source in this repository stays MIT.
- **stb_image** (`third_party/stb`) is public domain / MIT.
- **Noto Sans** (`assets/`) is under the SIL Open Font License.

Not affiliated with Amazon, Microsoft or Apple.
