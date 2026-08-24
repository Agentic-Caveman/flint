# Flint Symbol Protocol v1 (`symbols` over stdio)

Status: implemented by `flint-protocol`; served by `flint serve --stdio --project <path>`.

## Framing and envelope

- Transport: stdio, LSP `Content-Length` framing via the tested
  `flint_symbols::framing` codec. Hard limits: 8 KiB headers, 32 MiB bodies,
  JSON nesting ≤ 128.
- Envelope: JSON-RPC 2.0 shapes (`Request`, `Response`, notifications).
  Results are the serialized public runtime/symbol types; LSP values never
  cross this boundary.

## Negotiation

The client must send `initialize` before any symbol operation:

```json
{
  "jsonrpc": "2.0", "id": 1, "method": "initialize",
  "params": {
    "flintProtocolVersion": 1,
    "symbolProtocolVersion": 1,
    "symbolSchemaVersion": 1,
    "eventSchemaVersion": 1
  }
}
```

Any mismatch fails with a typed error (`symbol_operation_unsupported`) and the
session refuses all further symbol operations. The response is a
`ServerNegotiation` snapshot: protocol/schema versions, the public
`symbols.describe()` payload, position encodings, frame/body limits, the
reserved event-name set, and the advertised method list.

## Methods

```text
initialize                  symbols.describe        symbols.detect
symbols.activate            symbols.deactivate      symbols.status
symbols.overview            symbols.find            symbols.references
symbols.rename.prepare      symbols.rename.apply    symbols.operation.cancel
approval.respond   (host-only: never advertised to model-facing clients)
```

- Read methods accept their public request type plus an optional
  `"correlationId"`; `symbols.operation.cancel {"correlationId"}` cancels the
  matching in-flight operation.
- `symbols.rename.apply {"planId"}` consumes a previously prepared and
  authorized plan through the host approval broker.
- Unknown methods return `symbol_operation_unsupported`.

## Events

Server→client notifications use method `symbols.language_state_changed` with
`{eventSchemaVersion, sequence, event}`. Sequence numbers are monotonic per
connection. All sixteen reserved names from specification Section 22.2 are
advertised during negotiation; engines currently emit session-state events,
and the remaining producers land with their subsystems.

## Errors

Errors are typed envelopes `{code, message, steer?}` where `code` is the
stable snake_case symbol error code (for example `symbol_address_stale`,
`symbol_tools_disabled`). Hosts route on `code`; messages are presentation
only.

## Terminal behavior

Clean EOF ends the session normally. A framing or JSON violation answers once
with `symbol_protocol_violation` on id `null` and then closes the stream — a
partial parse is never treated as a semantic result.
