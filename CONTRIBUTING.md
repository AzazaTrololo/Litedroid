# Contributing

Bug reports and pull requests are welcome. For a large change, open an issue first so that we agree on the direction.

## Reporting a bug

Please include the Windows version, processor and graphics card, the output of `litedroid engine`, the Android version of the phone, and what you did. The end of the engine log helps too: `%LOCALAPPDATA%\litedroid\phones\<name>\emulator.log`. Read it before posting: remove proxy addresses, passwords and anything private.

## Checks

Before a pull request:

```powershell
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
python -m unittest discover -s tools/stage1/tests
python tools/probe/words.py
```

These start no emulator. After changing the window, also run `python tools/probe/look.py`: it opens every screen with made-up phones, takes pictures and reports layout trouble.

Whatever touches real Android has to be checked on a real emulator. "The command succeeded" is not a check: look at what an app sees. The scripts in `tools/probe` do that, each explains itself in its first lines.

## Words in the window

The window is in English, Ukrainian and Russian. The Russian text is the key: write it as `t("...")` or `` t`... ${value}` `` in the script of `crates/litedroid-ui/page/index.html`, or as it is in the markup, and add both translations to `<script id="words">` there. `python tools/probe/words.py` tells what is missing. If you do not know one of the languages, say so in the pull request.

## Code

- Rust stable, edition 2024. Names, comments and messages are in English.
- Write the failing test first. A bug is fixed when there is a test that caught it.
- One commit, one thought, with its tests. Prefixes: `feat:`, `fix:`, `docs:`, `test:`, `refactor:`, `chore:`.
- Libraries do not `unwrap()` what may fail on the user's computer. An error says what happened and what to do.
- Every wait has a time limit. External programs get a list of arguments, never a command line glued from text.
- Dependencies point only along the arrows in [docs/architecture.md](docs/architecture.md).

## Dependencies and other people's code

New libraries need a licence such as MIT, Apache-2.0 or BSD. Do not copy code without a licence or under GPL/AGPL. Do not commit system images, APKs from others, logs, keys or tokens.

By contributing you agree that your work is published under the [Apache License 2.0](LICENSE).
