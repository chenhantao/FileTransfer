# Architecture

Each running app instance acts as both a client and a server.

## Runtime Roles

- Discovery publisher: announces the local device on the LAN.
- Discovery listener: watches for other app instances.
- Control server: receives transfer requests and user decisions.
- Transfer client: connects to another peer to send files.
- Transfer receiver: writes accepted files to disk.

## Data Flow

```text
App starts
  -> Load or create local device identity
  -> Start TCP listener
  -> Publish mDNS service
  -> Browse LAN mDNS services
  -> Update peer list in GUI
```

When A sends files to B:

```text
A GUI selects B and files
  -> A sends transfer_request to B
  -> B GUI asks user to accept or reject
  -> B sends transfer_accept or transfer_reject
  -> A streams file bytes if accepted
  -> B verifies size/hash
  -> both sides update transfer status
```

## Main Components

### Discovery

Responsible for publishing and browsing `_filetransfer._tcp.local`.

Current implementation:

- publishes local device metadata with mDNS
- browses other `_filetransfer._tcp.local.` services
- filters out the current device by `device_id`
- removes peers when mDNS reports that the service is gone
- runs a TCP `ping` / `pong` health check every 5 seconds
- removes peers after 3 consecutive health check failures

### Peer Manager

Maintains known devices:

- device id
- display name
- OS
- IP address
- port
- last seen time

### Transfer Engine

Handles:

- transfer requests
- file metadata
- chunked file streaming
- progress events
- cancellation
- completion and failure states

### GUI Bridge

Connects backend events to frontend views:

- peer added / updated / removed
- incoming transfer request
- transfer progress
- transfer finished
