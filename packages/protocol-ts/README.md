# `@hexagon/protocol-ts`

Zero-drift TypeScript bindings generated from `crates/hex-protocol` via `specta` v2 (`specta-typescript 0.0.16`).

- `src/bindings.ts`: Auto-generated wire types (`Query / Command / Stream`, `ClientFrame`, `ServerFrame`, D09 orthogonal states, D15 `SafeU64` -> `number`, `UuidV7` / `Sha256Hex` -> `string`). Do not edit manually.
- `src/index.ts`: Thin frame builders, D15 `SafeU64` runtime guards, and JSON codec helpers re-exporting all generated types from `src/bindings.ts`.

Regenerate bindings after updating `crates/hex-protocol`:

```bash
HEX_UPDATE_TS_BINDINGS=1 cargo test -p hex-protocol --locked typescript_bindings_zero_drift
```
