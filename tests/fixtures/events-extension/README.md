# Events extension wire fixtures

`messages.json` holds the messages an `events/stream` reply is made of, copied as they are from the examples of the MCP Events extension (SEP-3415), `io.modelcontextprotocol/events`, at `modelcontextprotocol/ext-events` commit `ce5539af01ec8fd75f97f6f4978dffd041b15411` (2026-12-09), `specification/beta/events/events.mdx`: § Push-Based Delivery (`active`, `event`, `error`, `result`), its Lifecycle (`heartbeat`) and § Subscription Termination (`terminated`).

`tests/mcp/events.rs` checks that each message the server sends has the example's fields, each of the same JSON type. The values, and what is inside an event's `data`, are the example's own.
