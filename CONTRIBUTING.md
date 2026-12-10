# Contributing to Open Glasses

Thanks for helping! A few rules keep the project healthy:

1. **Open an issue first** for anything bigger than a typo, so we can agree on the approach.
2. **Keep og-core pure.** No I/O, no async runtime, no platform APIs, and every function has a unit test.
3. **Measure, don't guess.** Performance or token claims need numbers, either from `og tokens` or from a log on real glasses.
4. **Never commit secrets** (API keys, signing files) or the glasses SDK itself.
5. **Privacy first.** No face or voice recognition, and no feature that hides or disables the capture LED.

## Development

```bash
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
```

Commit messages: short imperative subject (`frame: penalize glare`), with the why in the body.

## Sign your commits (DCO)

Contributions are accepted under the project's Apache-2.0 license. Add a sign-off line to every commit (`git commit -s`) to certify the [Developer Certificate of Origin](https://developercertificate.org/), meaning you wrote the code or have the right to submit it. Contributors are credited in the release notes.

## Code of conduct

We follow the [Contributor Covenant 2.1](https://www.contributor-covenant.org/version/2/1/code_of_conduct/). Be kind; assume good intent.
