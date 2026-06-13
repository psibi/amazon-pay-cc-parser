# ARCHITECTURE.md

## Overview

**Amazon Pay CC Parser** parses Amazon Pay ICICI Bank (India) credit card PDF statements into structured CSV data. It extracts transactions (date, description, reference number, amount, and reward points) from PDF text. Two delivery modes: a CLI binary and a browser-based WebAssembly UI.

## Project Structure

```
amazon-pay-cc-parser/
├── Cargo.toml              # Workspace root (amazon-pay-cc-parser lib + bin)
├── justfile                # Task runner (build, serve, test, release)
├── rust-toolchain.toml     # Pinned Rust toolchain version
├── src/
│   ├── lib.rs              # Library root — PDF extraction + encryption handling
│   ├── main.rs             # CLI binary entry point (clap)
│   └── parser.rs           # Core parsing logic (winnow combinators)
├── cc-parser-ui/
│   ├── Cargo.toml           # UI crate (cdylib for WASM, depends on root crate)
│   ├── Trunk.toml           # Trunk bundler config
│   ├── index.html           # HTML shell with embedded CSS
│   └── src/
│       ├── lib.rs           # WASM entry point (mounts Leptos app)
│       └── app.rs           # Leptos CSR component (upload, table, CSV export)
├── docs/                   # Built static site (GitHub Pages)
└── pay.pdf                 # Sample input
```

## Data Flow

```
PDF bytes
    │
    ▼
lib::extract_text_from_pdf_bytes   ← lopdf extracts raw text from PDF
    │
    ▼
parser::parse_transactions         ← winnow parser, multi-pass extraction
    │
    ▼
Vec<Transaction>
    │
    ├── [CLI]  → csv::Writer → transactions.csv
    └── [WASM] → leptos signals → HTML table + Blob download
```

## Core Type

```rust
pub struct Transaction {
    pub date: String,         // DD/MM/YYYY
    pub description: String,  // merchant / transaction description
    pub amount: Decimal,      // absolute amount (rust_decimal)
    pub is_credit: bool,      // true = credit (CR), false = debit
    pub reward_points: u32,   // reward points earned
    pub reference: String,    // transaction reference / serial number
}
```

## Parsing Algorithm

The parser (`parser::parse_transactions`) extracts transactions in three passes:

### Pass 1: International Transactions
Scans the text for `# International Spends` markers, extracts date/reference from preceding lines, and reads description, reward points, and amount from adjacent columns.

### Pass 2: Credit Summary Transactions
Finds the `CREDIT SUMMARY` section and extracts tabular-format transactions with date/serial pairs, matching them to descriptions from `Transaction Details`, reward points from `Reward Points`, and amounts from `Intl.# amount` columns.

### Pass 3: Spend Overview Transactions
Line-by-line parsing with two sub-modes:

- **Single-line transactions**: Date + reference + description + reward + amount on one line. Handles token merging (e.g., `IN409.00` split into `IN` + `409.00`), foreign currency pairs (e.g., `23.6 USD`), and trailing `CR` markers for credits.
- **Multi-line transactions**: Date on one line, reference/description/reward/amount each on separate lines, terminated by a `#` marker.

Non-matching lines (headers, card number lines with `XX`, billing cycle info, totals, `#` separators) are skipped silently.

### Heuristics

- **Date format**: `DD/MM/YYYY` — exactly 10 characters. Detection via byte-pattern scan.
- **Credit indicator**: Amount suffix `CR` (or ` CR`) denotes a credit; absence denotes a debit.
- **Amount/reward disambiguation**: Between the last two tokens on a transaction line, the decimal value is the amount and the small integer is the reward points.
- **Token normalization**: Inline `IN` prefix on amounts (e.g., `IN409.00`) is split into a description fragment and a numeric amount. Trailing `%` or `%CR` is stripped.
- **Column extraction**: Uses header markers (`Transaction Details`, `Reward`, `Intl.#`) to locate columns in credit summary sections.

## Key Dependencies

| Crate | Purpose |
|---|---|
| `winnow` | Parser combinator framework (modern successor to `nom`) |
| `lopdf` | PDF reading, text extraction, and encryption handling |
| `clap` (derive) | CLI argument parsing |
| `csv` | CSV serialization |
| `rust_decimal` | Exact decimal arithmetic for monetary amounts |
| `anyhow` | Ergonomic error handling in CLI |
| `leptos` (csr) | Reactive UI framework — client-side rendering only |
| `wasm-bindgen` / `web-sys` / `js-sys` | Browser API bindings for WASM |

## Build System

- **Cargo workspace** with two members: the root crate (lib + bin) and `cc-parser-ui` (cdylib + rlib).
- **Trunk** bundles the WASM UI with `index.html` into a static site.
- **`just`** task runner wraps common commands (`just build`, `just serve`, `just test`, `just release`).
- **`rust-toolchain.toml`** pins the Rust toolchain for reproducible builds.
- CI runs `just ci` on push/PR to `main` via GitHub Actions.
- `just build-docs` produces a `docs/` directory for GitHub Pages deployment at `/amazon-pay-cc-parser/`.
- All processing is **client-side only** — no server, no data leaves the browser in the Web UI.

## Design Decisions

- **Multi-pass extraction**: Amazon Pay statements have three distinct layouts (spends overview, credit summary, international spends). Each is handled by a dedicated extraction pass, merging results by unique reference number.
- **Line-oriented parsing with token-level normalization**: Each line is parsed independently, but tokens are first normalized to handle PDF extraction artifacts (`IN` prefix merging, `%` suffix stripping, foreign currency pairs).
- **No sign = debit**: Amazon Pay statements use bare amounts for debits and `CR` suffix for credits. The parser stores absolute amounts with a separate `is_credit` flag.
- **Decimal arithmetic**: `rust_decimal::Decimal` is used instead of `f64` to avoid floating-point rounding errors in monetary values.
- **`lopdf` over `pdf-extract`**: `lopdf` provides finer control over PDF reading and supports encrypted PDF detection/decryption.
- **Leptos CSR only (no SSR)**: The Web UI is fully client-side with no server component. The `csr` feature flag is used exclusively.
- **`cdylib` + `rlib` for UI crate**: `cdylib` is required for WASM compilation; `rlib` allows the crate to be used as a Rust library dependency.
