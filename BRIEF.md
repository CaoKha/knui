# knui brief

## Goal

Build a native desktop app in Rust that orchestrates coding agents, as herdr-app does, and renders live web pages in its own panes with a full browser engine of the class Ardia uses (Chromium). Linux first, mobile later.

## Problem

herdr-app runs agents in persistent terminals but has no browser engine. The earlier workaround, the Preview mod, streamed a hidden Chromium into Herdr as JPEG files. It reached 28-47 fps while Chromium alone held 58-60, so the loss was in frame transport and drawing, not in the engine. Web pages need to be first-class panes beside the terminals, with native scrolling and input.

## Scope

- Orchestrator: spaces, tabs and split panes; persistent terminals owned by a process separate from the UI; an agent list with status (working, blocked, done, idle).
- Web engine: a pane that loads real sites, takes keyboard, pointer and wheel input, and keeps logins in its own profile across restarts.
- Browser scope: engine in a pane plus basic navigation, popups, clipboard and a persistent profile. Ads and trackers are blocked by the engine itself, with a switch per site. No extensions, bookmarks, history page or sync. Agent control of a pane comes later, opt-in per pane, with a separate profile by default.
- All code we write is Rust, with no JS in the app itself. Libraries are chosen for performance.
- Keep orchestration logic separate from UI and engine code, so a mobile client can reuse it.

## Done when

Measured in a release build on the Linux dev machine, over at least 3 runs, from the compositor's presentation timestamps:

- Scrolling a page in a pane presents 60 fps, with 95% of frame gaps under 25 ms.
- Wheel event to the first presented frame that shows it: under 50 ms.
- Total memory of all processes stays flat over 10 minutes of scrolling.
- Typing, clicks and a form login work on a local test page, and its cookie survives an app restart.
- A program running in a terminal survives a UI restart, and an agent's status change shows in the agent list.
- No UI or engine process is left after a normal quit or a `kill -9` of the app. Only the terminal process and its programs stay.
