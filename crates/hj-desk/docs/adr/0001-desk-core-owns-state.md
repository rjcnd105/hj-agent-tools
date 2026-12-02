# hj-desk keeps one persisted Snapshot per Desk, renewed by events

The app must open on the last known state at once, and a Herdr panel mod must be able to show the same data without asking the trackers and forges again. So hj-desk writes one Snapshot per Desk to disk, in a versioned shape. The GPUI app and a Herdr panel mod are both clients of that one file. The Snapshot is renewed when its sources report a change: git folders are watched, Herdr sends agent events, and a chat message about a ticket asks for that ticket's View again.

## Considered Options

- **A memory cache inside the app.** This is what the app did first. It was dropped because each launch began blank, and a second client had to rebuild the same state with its own service calls.
- **A daemon that owns the state.** It gives every client live data, but it adds a process to install, start, upgrade and debug, for one person on one machine. A file that the open app keeps current gives the mod the same data.
- **A timer per feature.** Each feature read its source on its own interval. It was dropped because the timers cost CPU while nothing changed and still showed a change late.

## Consequences

- The Snapshot file is a contract. A change to its shape is a version change, and a client that reads an unknown version treats the file as absent.
- A new source of change joins as an event that asks for a Refresh. A timer is the last resort, for a source that can send no event.
- While the app is closed nothing renews the file, so every client shows the Snapshot's age.
