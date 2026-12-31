# Contributing

Ratatoskr is an early preview with a plan of its own, so please **open an
issue before you write code**: say what you want to change and why. Reports of
what went wrong when you tried it are as welcome as code. For a vulnerability,
see [SECURITY.md](SECURITY.md) instead.

## How work is done

Work is cut into small goals in `docs/roadmap/plan.toml`, each with checks that
decide when it is done, and `scripts/gate.py` records them.
[docs/roadmap/PROCESS.md](docs/roadmap/PROCESS.md) explains it. You do not have
to run the gate yourself: a maintainer turns an agreed change into a goal.

## Before you send a pull request

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
python3 -m unittest discover -s scripts -p 'test_gate.py'
```

You need Rust 1.97 or later, a C compiler, Python 3 and, for one test, Node 22
or later. The same checks run on Fedora 45 for each pull request.

- A change in behaviour comes with a test that fails without it.
- If you add or update a dependency, run `python3 scripts/third_party.py` and
  commit what it writes. Permissive licences only: no GPL, LGPL or AGPL.
- Do not copy code from Hula, Bongo or Apache Wave. They are references for
  design.
- Work written with the help of an AI is fine. You answer for it as for your
  own.

Pull requests are merged with a merge commit, never squashed or rebased: the
records of the gate name commits.

## Licence

What you contribute is under the [Apache License 2.0](LICENSE), as its section
5 says. There is nothing to sign.
