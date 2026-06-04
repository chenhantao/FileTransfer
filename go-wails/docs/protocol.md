# Protocol

Control messages use newline-delimited JSON. File bytes are sent as binary frames after a transfer is accepted.

## Device Info

```json
{
  "device_id": "uuid",
  "device_name": "Windows PC",
  "os": "Windows",
  "version": "0.1.0",
  "port": 38456
}
```

## Transfer Request

```json
{
  "type": "transfer_request",
  "request_id": "uuid",
  "from": {
    "device_id": "uuid",
    "device_name": "MacBook Pro"
  },
  "files": [
    {
      "relative_path": "demo.zip",
      "size": 104857600
    }
  ],
  "total_size": 104857600
}
```

## Transfer Accept

```json
{
  "type": "transfer_accept",
  "request_id": "uuid"
}
```

## Transfer Reject

```json
{
  "type": "transfer_reject",
  "request_id": "uuid",
  "reason": "user_rejected"
}
```

## Transfer Complete

```json
{
  "type": "transfer_complete",
  "request_id": "uuid",
  "status": "ok"
}
```

