# beet_esp has moved

Work in `beet_micro/crates/beet_esp`, in the repository <https://github.com/mrchantey/beet_micro>, and read the `AGENTS.md` there and at its root. Never commit here: this repository's main is closed.

A commit made here that isn't on its main is carried over from its clone:

```sh
git format-patch origin/main --stdout > moved.patch
git -C ../beet_micro am --directory=crates/beet_esp "$PWD/moved.patch"
```
