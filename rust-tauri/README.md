# FileTransfer Rust/Tauri Version

This version is planned as a lightweight desktop app built with Tauri and Rust.

## Goal

- Discover nearby devices on the same LAN.
- Show online peers in a GUI.
- Send files directly between two devices.
- Require receiver approval before transfer starts.
- Show transfer progress, success, failure, and rejection states.

## Suggested Stack

- GUI shell: Tauri
- Frontend: TypeScript, HTML, CSS
- Core runtime: Rust
- LAN discovery: mDNS / DNS-SD
- File transfer: TCP
- Control protocol: JSON messages over TCP
- Integrity check: SHA-256

## Planned Modules

```text
rust-tauri/
  README.md
  docs/
    architecture.md
    protocol.md
  src-core/
    discovery/
    peer/
    transfer/
    security/
```

## Development Plan

1. Build the Rust core for device identity and peer discovery.
2. Add a TCP control server for transfer requests.
3. Add binary file streaming after receiver approval.
4. Expose core events to the Tauri frontend.
5. Build the device list, request dialog, and transfer task GUI.

## MVP Scope

- Single-device instance per computer.
- Device list auto-refresh.
- Single and multi-file send.
- Receiver confirmation dialog.
- Default save directory.
- Progress bar.
- Safe filename handling.

## Run The Current GUI Shell

Install frontend dependencies once:

```bash
npm install
```

Run the desktop app:

```bash
npm run tauri:dev
```

The current stage includes the GUI shell, LAN discovery through mDNS, and a TCP-based transfer request confirmation flow. Real file streaming will be connected in later stages.

Run two local development instances:

```bash
npm run dev:a
npm run dev:b
```

These scripts start two app instances with different names, transfer ports, and Vite dev-server ports so they can discover each other on one machine.

## Current Discovery Behavior

- Publishes this device as `_filetransfer._tcp.local.`
- Discovers other FileTransfer apps on the same LAN
- Filters out the current device from the peer list
- Refreshes the GUI peer list every 2 seconds
- Removes devices when mDNS reports that they are gone
- Runs a TCP health check every 5 seconds and removes devices after 3 consecutive failures

## Current Request Flow

- Click `Send` on a nearby device to choose one real file.
- The receiver sees a confirmation dialog.
- The receiver can accept or reject.
- If accepted, the sender streams the file over TCP.
- The receiver saves the file to `Downloads/FileTransfer`.
- The sender and receiver see the result in the transfer list.

## Current File Transfer Core

- Sends one real file over TCP using a JSON header plus binary file bytes.
- Receives into a destination directory with safe filename handling.
- Automatically renames files when the target name already exists.
- Verifies SHA-256 after receipt and deletes corrupt output.
- Covered by local TCP tests for small, empty, and large files.
