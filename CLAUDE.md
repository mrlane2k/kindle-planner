# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## What this is

Planner: a standalone app for a jailbroken Kindle Scribe Colorsoft. Day, Week and Month views, read-only Microsoft 365 (work) and Apple iCloud (personal) calendars, US holidays, typed tasks, and handwriting in colour on each day and on a notes page per meeting. `README.md` is the end-user document and is shipped in the release zip; it states the security and limitation claims, so update it when behaviour it describes changes.

The repository was once a fork of the Grimoire notebook app; that was removed on 2026-12-22. All that remains of it is FBInk's source and the GPL text.

## Commands

```sh
cargo +1.97.1 test                          # all host tests
cargo +1.97.1 test app::tests::typing_a_task   # one test
cargo +1.97.1 run -- --shots /some/dir      # PNG of every screen with sample events (1986x2648)
cargo +1.97.1 run -- --icon icon.png        # the Library cover the launcher embeds
PLANNER_SKIP_FBINK=1 cargo +1.97.1 check --target armv7-unknown-linux-musleabihf --features kindle   # type-check device code, no C compiler needed
./build.sh                                  # tests, ARM build, dist/Planner.sh and dist/Planner-<version>.zip; needs Zig and Python 3
```

After changing anything visible, render `--shots` and look at the PNGs: that is the only way to see the UI without a device. `PLANNER_TODAY=YYYY-MM-DD` fixes the date.

`dist/` is build output, but the owner also keeps a filled-in `calendars.conf` there (it holds an Apple app-specific password): do not read, print, delete or commit it.

## Releases

`.github/workflows/build.yml` runs `./build.sh` on a Linux runner (Zig 0.17.1 from PyPI; GitHub's macOS runners never picked the job up) for every push and pull request and uploads `Planner.sh` as a workflow artifact. Pushing a tag `vX.Y.Z` that matches `version` in `Cargo.toml` also publishes a GitHub release with `Planner.sh`, the zip, `calendars.conf.example` and checksums. To release: bump `version` in `Cargo.toml` (and `Cargo.lock` via a build), commit, then `git tag vX.Y.Z && git push origin main vX.Y.Z`. The repository is public at github.com/mrlane2k/kindle-planner; commits there use the owner's GitHub no-reply address (set in this repo's git config).

## Device status

The app is in use on one Scribe Colorsoft (1986x2648, 32 bpp, rotation 3, MediaTek driver, firmware 5.20.1.0.2). Confirmed there by the owner: the launcher, UI pause and restore, touch, pen ink with the low-latency pen mode, and both calendar syncs. Changes can only be tested on the host; the owner copies `dist/Planner.sh` to the Kindle and sends back `planner/planner.log`. Say plainly which changes have not run on the device. The log never records event titles, tokens or passwords; keep it that way.

## Architecture

- `app.rs` is the whole UI and is platform-free: it takes `touch`/`pen`/`tick` calls and returns `Damage` (a rectangle plus a `Refresh` mode). The host build drives it from tests; `kindle.rs` drives it from evdev and shows each `Damage` through FBInk. Screens are immediate-mode: every `render()` rebuilds a hit list of `(Rect, Action)`, and all behaviour goes through `App::act(Action)`. Tests tap by finding an `Action` in that list.
- Layout is in units of 1/1000 of the screen width (`Ui` in `app.rs` scales to pixels).
- Two canvases: `base` (the page without ink) and `screen` (base + ink + keyboard). Erasing and settling repaint a small area from `base` instead of redrawing a screen.
- E-ink constraint that shapes the pen code: the fast refresh mode shows only black and white. Live strokes are therefore drawn black and sent as `Refresh::Ink`; 700 ms after the pen rests, `settle()` redraws them in their real colour with a colour refresh and saves the page. A highlighter is live as a thin black line and gets its width and colour on settle.
- `Refresh` modes map to waveforms in `csrc/fbshim.c` (Ink=DU, Ui=GL16, Color=GLRC16, Full=GCC16 with flash on colour panels). Whole-screen colour refreshes are slow on e-ink: return the smallest `Damage` that is correct (the keyboard and tool changes already do).
- Pen mode (`Display` in `kindle.rs`): the MediaTek driver's low-latency path. It may only carry DU updates and must never overlap a standard update, so it is entered for ink once the last standard update has finished and left (after waiting for the last ink marker) before any other update. `display no-pen-mode` in `planner/input.conf` turns it off.
- The pen's events must keep being read while writing (the kernel buffers only 128): nothing on the main loop may block. Network is on threads in `sync.rs`; the only blocking screen wait is after a `Full` refresh.
- Pen input: the eraser end erases; the side button (`App::pen_button`) highlights; both are read when the pen touches down.
- Ink is stored as strokes in page units (10000 across), one file per page under `<data>/ink/<key>.ink`. Keys are `day-YYYYMMDD` or an event's key (`ms-…`/`ic-…`, a hash of the provider id; `hol-us-<year>-<n>` for holidays), plus `-pN` for further pages. Keys become file names, so they are validated to `[a-z0-9-]`.
- `sync.rs` keeps promises the README makes to the user; keep them when editing: read-only requests only, every URL (redirects included) checked against a per-provider host allowlist, bearer tokens never sent through redirects, credentials and the event cache only in the private 0700 folder (`/var/local/planner-private`), HTTPS via the system `curl` with its config on stdin. Network failures retry after 30 s doubling to 5 min; anything else waits the 15-minute period. Microsoft is not synced in the background before its first sign-in (that run would shut out the sign-in itself).
- iCloud events carry their calendar's id and name; `hidden-calendars.json` in the private folder lists the ones the user unticked. `calendars.conf` in the data folder is imported into private storage on start and then deleted.
- Settings the user changes on the Settings screen live in the data folder: `workday.conf` (`store::Workday`: the Day screen's working-day lines, on/off, days, start and end) and the `no-holidays` marker file.
- `holidays.rs` computes US holidays on the device (no network). New days are appended after the existing ones so earlier keys, and the notes named by them, keep their numbers.
- Packaging (`build.sh`, `kindle/`): `dist/Planner.sh` is one self-contained scriptlet for the Kindle's `documents` folder: a header (`Name`/`Author`/`Icon` as a base64 PNG/`DontUseFBInk`, which must stay in the first lines), a shell script, a marker line, then a tar of the binary, `run.sh` and `calendars.conf.example`. It unpacks to `/mnt/us/planner` when its build id changes; `run.sh` pauses the Kindle's UI, runs the app and restores the UI.
- The embedded font is a Latin subset of Noto Sans; other characters draw as `?`.

## Build gotchas (already handled in `build.sh`/`build.rs`)

- Zig is the ARM C compiler, linker and `ar` through wrapper scripts written to `target/tools/`. The Mac's own `ar` makes archives the ARM linker sees as empty.
- FBInk is built from `third_party/FBInk` with `FBINK_FOR_KINDLE`, `FBINK_MINIMAL`, `FBINK_WITH_DRAW` and `FBINK_WITH_IMAGE`, plus `qimagescale/qimagescale.c`. That copy leaves out FBInk's `fonts/`, `tools/`, `utils/` and `resources/`, which this build does not use; enabling another FBInk feature may need them back from upstream.
- Licences: this project's own code is MIT (`LICENSE`). FBInk in `third_party/` is GPL-3.0-or-later, and the Kindle binary contains it, so the built binary is distributed under the GPL (`LICENSE-GPL-3.0.txt`, shipped in the zip). Keep both files and keep the README's licence section saying so.
