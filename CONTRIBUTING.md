# Contributing to Memoris

Bug reports, feature requests and pull requests are welcome, in English or Japanese.

**Memoris puts being lightweight first.** A change that makes launch, typing, memory or idle CPU worse is not accepted, however useful the feature is.

## Bug reports

[Open an issue](https://github.com/izu12ki/Memoris/issues/new/choose) with your system, the version of Memoris and the steps that cause the problem. Reports from Windows and Linux help the most, because Memoris has hardly been used by hand there. Remove anything private from notes and screenshots before you attach them.

## Feature requests

Open an issue and describe what you are trying to do, not only the feature you have in mind.

## Pull requests

- **Small fixes**, such as bugs and typos: send them straight away.
- **New features**: open an issue first, so that you don't build something that can't be merged.
- **Changes that can affect performance**: include measurements from before and after, as described below.

Before you send it, run:

```bash
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --check
```

If you change the sync server in [cloudflare/](cloudflare), also run these in that folder (you need Node.js):

```bash
npm ci
npx vitest run
npx tsc --noEmit
```

The app has its own copy of the server for tests ([src/sync/fake.rs](src/sync/fake.rs)). To check that the app and the real Worker still agree, start the Worker on your computer as described in [cloudflare/README.md](cloudflare/README.md#run-it-on-your-computer), then run this in the repository root with the same key:

```bash
MEMORIS_SYNC_URL=http://localhost:8787 MEMORIS_SYNC_KEY=your-local-key \
  cargo test --locked --lib -- --ignored speaks_to_a_real_worker
```

No Cloudflare account is needed for any of this.

Text shown on screen goes in [src/i18n/](src/i18n), one file per language. Write the ones you can, put the English text in the others, and say so in the pull request. Corrections to existing translations are welcome too.

## Performance

Measurements are required if your change touches any of these:

- launch, typing, drawing or search
- reading or saving notes
- dependencies, including their versions and features
- anything that keeps running while Memoris is idle

If you are not sure, measure.

### How to measure

Measure `main` and your branch on the same computer, one right after the other, with other apps closed. To keep a copy of `main` next to your branch:

```bash
git fetch https://github.com/izu12ki/Memoris main
git worktree add --detach ../memoris-main FETCH_HEAD
(cd ../memoris-main && cargo build --release --locked)
cargo build --release --locked
```

**Launch, memory, idle CPU and size** (macOS only, about a minute each):

```bash
scripts/measure.sh ../memoris-main/target/release/memoris
scripts/measure.sh
```

**Typing and search** (any system). Run these in both folders:

```bash
cargo test --release --locked --test ui -- --ignored typing_cost --nocapture
cargo test --release --locked --lib -- --ignored search_cost --nocapture
```

Paste both sets of results into the pull request. If you don't have a Mac, say so, and the maintainer will run `scripts/measure.sh`.

### What is accepted

- On an M2 Mac, every line of `scripts/measure.sh` must say `OK`. A result over its limit is not merged.
- The limits in `measure.sh` and `typing_cost` are set for an M2 Mac, so a slower or busy computer can go over them, even on `main`. In that case, paste the numbers anyway; the comparison with `main` is what matters.
- Within the limits, results still should not be worse than `main`. Numbers vary a little between runs, so measure again if they differ. If your branch is worse every time, it is not merged as a rule.
