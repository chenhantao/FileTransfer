# FileTransfer Go/Wails Version

This version is planned as a cross-platform desktop app built with Wails and Go.

## Goal

- Discover nearby devices on the same LAN.
- Show online peers in a GUI.
- Send files directly between two devices.
- Require receiver approval before transfer starts.
- Show transfer progress, success, failure, and rejection states.

## Suggested Stack

- GUI shell: Wails
- Frontend: TypeScript, HTML, CSS
- Core runtime: Go
- LAN discovery: mDNS / DNS-SD
- File transfer: TCP
- Control protocol: JSON messages over TCP
- Integrity check: SHA-256

## Planned Modules

```text
go-wails/
  README.md
  docs/
    architecture.md
    protocol.md
  internal/
    discovery/
    peer/
    transfer/
    security/
```

## Why This Version May Be Easier First

Go is usually easier to start with than Rust for network tools:

- simple concurrency with goroutines
- straightforward TCP APIs
- fast compile times
- good standard library for files and networking

For your current learning path, this is probably the better first implementation.

## Development Plan

1. Build the Go core for device identity and peer discovery.
2. Add a TCP control server for transfer requests.
3. Add binary file streaming after receiver approval.
4. Expose core events to the Wails frontend.
5. Build the device list, request dialog, and transfer task GUI.

## MVP Scope

- Single-device instance per computer.
- Device list auto-refresh.
- Single and multi-file send.
- Receiver confirmation dialog.
- Default save directory.
- Progress bar.
- Safe filename handling.

