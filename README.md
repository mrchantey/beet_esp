# beet_esp has moved

It is now [`crates/beet_esp`](https://github.com/mrchantey/beet_micro/tree/main/crates/beet_esp) in [`beet_micro`](https://github.com/mrchantey/beet_micro), the home of Beet on every microcontroller. All of this repository's history went with it, each commit under the id it had here.

Nothing more is added here. What remains is the code as it stood on 2 January 2027.

To move a checkout:

1. Clone `beet_micro` beside `beet` and `beet_fork`.
2. Copy this folder's `.env`, if it has one, to `beet_micro/crates/beet_esp/.env`.
3. Run each recipe as `just esp <recipe>` from `beet_micro`, or as `just <recipe>` from its `crates/beet_esp`.
