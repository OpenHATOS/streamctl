# WS-604 remote: observed behavior

What every button on the web remote (`/rc`, WebSocket `ws://host:81/`, one `#<code>` frame per press)
does, in each mode, measured on a real clock (firmware V2.06D) with a webcam photographing the display
and the webcam's microphone recording. Cross-checked against the vendor guide. Photos are in `docs/ws604-remote/`.

Method: for each button, photograph the display before and after, press it over one connection (the
client holds the connection open 500 ms after a frame, or the clock drops the press), then press M1 to reset.
Beeps: record the mic, compare 100 ms RMS windows against the noise floor (~950). `docs/ws604-remote/audio.py` does the analysis.

## Modes

Mode **selector** numbers (shown as `01`-`08`) and what each one is:

| # | Mode | Display | Entered by |
|---|------|---------|------------|
| 1 | Clock (time of day) | `H:MM`, colon blinks each second | `M1`, or selector 1 + Play/Pause |
| 2 | M2 countdown | `SS:CS` (seconds, hundredths) | `M2`, or selector 2 + Play/Pause |
| 3 | M3 countdown | `MM:SS` | `M3`, or selector 3 + Play/Pause |
| 4 | M4 countdown | `HH:MM` | `M4`, or selector 4 + Play/Pause |
| 5 | Count-up timer, seconds | `SS:CS`, to 99.99 s, then beeps and stops | selector 5 + Play/Pause |
| 6 | Count-up timer, minutes | `MM:SS`, to 99:59 | selector 6 + Play/Pause |
| 7 | Count-up timer, hours | `HH:MM`, to 99:59 | selector 7 + Play/Pause |
| 8 | Free number display | blank until you type | selector 8 + Play/Pause |

`modes-1-4.jpg` and `modes-5-8.jpg` show each mode on entry, 4 s later, and after each Play/Pause.

### The selector

- `Mode+` / `Mode-` open the selector one step from the *current* mode: from the clock `Mode+` shows `02` and `Mode-` shows `01`; from mode 6, `Mode+` shows `07` and `Mode-` shows `05`.
- `Mode+` wraps `08` to `01`. `Mode-` stops at `01` (no wrap). Stepping is by one per press (`selector.jpg`).
- `Play/Pause` confirms the shown number and enters that mode. `M1` leaves the selector for the clock.
- No timeout: still at `04` after 50 s.
- Stepping off and back (`Mode-`, `Mode+`, `Play/Pause` from mode 6) re-enters the same mode.

## Button by mode

`-` means no visible or audible effect.

| Button | Clock | Countdown 2/3/4 | Count-up 5/6/7 | Display 8 | Selector |
|--------|-------|-----------------|----------------|-----------|----------|
| `0`-`9` | - | type the time, right to left: `1`, `12`, `1:23`, `12:34`; a 5th digit is ignored | `-` (tried `0` in mode 6) | append a digit, right-aligned, up to 4 | not tested |
| `<-` (back) | - | - (tried in M3) | - (tried in mode 6) | **backspace** (`1234` becomes `123`) | not tested |
| `:` (colon) | - | - (tried in M3) | - (tried in mode 6) | **toggles the colon** on/off | not tested |
| `Num+` / `Num-` | - | - (tried in M3) | - (tried in mode 6) | - | not tested |
| `Play/Pause` | - | **start / pause** | **start / pause** (mode 7 not seen moving in 7 s; see below) | - | **confirm mode** |
| `M1` | stays on clock | **leave to clock** | **leave to clock** | **leave to clock** | **leave to clock** |
| `M2` `M3` `M4` | open that countdown in a **blank `00:00` input state** | press again: **clears to `00:00`** | switch to that countdown (blank) | same | not tested |
| `Mode+` / `Mode-` | open selector | open selector | open selector | open selector | step |
| `ON/OFF` | **blanks / restores** the digits (LEDs stay on) | not tested | no effect (tried in mode 6 while running) | not tested | not tested |
| `12/24` | **toggles 12/24-hour** (`10:24` to `22:24`) | not tested | not tested | not tested | not tested |
| `Mute` | toggles the buzzer (below) | not tested | not tested | not tested | not tested |

Evidence: `onoff-1224.jpg`, `digit-entry-m3.jpg`, `mode8.jpg`, `m-keys.jpg`.

## Things worth knowing

- **Direct M-keys never load a preset.** `M2` / `M3` / `M4` always open a blank `00:00` awaiting digits (`m-keys.jpg`). The presets (default 24 s, 5 min, 1 h 30 min; editable via `/defaultSetup`) show only when you enter mode 2/3/4 through the selector, and then they show whatever the countdown was *last left as*, not necessarily the preset.
- **Entering a count-up mode through the selector resets it to `00:00`**, even if it was paused at `00:05` (`countup-reset.jpg`). Nothing else resets a count-up: `<-`, `:`, `Num+/-`, `0` and `Mute` do nothing. So reset = re-enter.
- **Invalid values are accepted.** `56:78` in M3 displayed as typed and counted down from 78 seconds, with no beep.
- **Leaving with `M1` appears to stop a countdown.** A `03:00` M2 countdown started, then left with M1 after about a second, produced no completion beep in the next 14 s (one trial; count-up modes not tested).
- **Mode 7** is `HH:MM`, so it shows no change for a minute. The guide says its colon flashes while running and holds still when paused; four photos 0.45 s apart did not settle this (the colon appeared in only two).
- **Mode 8** ignored `Play/Pause` and `Num+/-` when tried.

## Mute and sound

- The yellow LED beside the display is the buzzer state: **on = sound, off = muted** (`mute-led.png`, before and after one `Mute` press). The green LED is Wi-Fi; there is a blue one for alarms (not lit here).
- `Mute` toggles. Pressing it once from the starting state muted the clock; pressing again restored the sound.
- **The clock does not beep on ordinary key presses**, muted or not. I recorded Mode+, M1, Play/Pause, digits, `<-`, `:`, `Num+/-` and `Mute` itself (noise floor ~950 RMS, nothing above 3x).
- **The only sound found is the countdown-complete beep.** M2 set to `00:05` (0.05 s) and started:
  - muted: silence (peak RMS 1243, floor 953)
  - unmuted: a steady beep about **1.0 s long at about 2.7 kHz**, RMS about 8500 (about 9x the floor), the moment the display reached `00:00` (`mute-beep.jpg`).
- The guide also says the clock beeps on **wrong input** (during remote time setup) and when a count-up timer hits its limit. I did not find a button input that beeps in normal use.

## For the streamctl plugin

- Return to the clock: `m1`, from anywhere.
- Enter a count-up timer from anywhere, deterministically: `m1`, then `mode_plus` x (N-1), then `play_pause` (N = 5, 6 or 7). `Mode+` from the clock lands on `02`, so N-1 presses reach N.
  - Mode 5 stops at 99.99 s and beeps. **For a stopwatch that runs longer, mode 6 (`MM:SS`, to 99:59) is the practical one**, then mode 7.
- Start / pause: `play_pause`. Reset to zero: re-enter the mode (`m1`, then the same sequence).
- A key's `press` = "enter on first press, then toggle" and `long_press` = `m1` fits this exactly. Entering does not start the timer.

## Not covered

- Selector: digits, `<-`, `:`, `Num+/-`, M-keys, `ON/OFF`, `12/24` inside the selector.
- `ON/OFF` and `12/24` inside countdowns, mode 8, mode 7.
- `Num+/-`, `:`, `<-` in modes 2, 4, 5, 7 (tried only in M3 and mode 6).
- Running a count-up to its limit, and what the "wrong input beep" is.

## Anomaly: the time of day changed during testing (resolved)

Midway through, the clock's time of day restarted near midnight (`0:16` at about 22:44 local). The owner says another agent had interacted with the clock earlier in the session, which is the likely cause; none of the remote buttons tested here are documented to set the time. Fixed afterwards with `POST /clockSetup` through the plugin's client (`cargo run -p ws604 --example sync_time -- <host>`): the clock then read `10:52` (12-hour) at 22:52 local, and the write returned a success status, so the client's `set_time` request format is accepted by the V2.06D firmware.

## State I left the clock in

Mode 1 (clock), time synced to the system clock, 12-hour format, **unmuted** (yellow LED on, as found), M2/M3/M4 typed back to `24:00` / `05:00` / `01:30`.
