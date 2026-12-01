# Releasing LocalIMAP

## One-time setup

1. **Create the main repository** `github.com/nikitaycs50/localimap` and push this repo:

   ```sh
   gh repo create nikitaycs50/localimap --public --source . --push \
     --description "Your own IMAP server on your computer - back up & migrate mail with any mail client"
   ```

2. **Upload the social preview**: repository *Settings → General → Social preview →*
   upload `assets/png/social-preview.png`. Add topics such as `imap`, `email`,
   `backup`, `migration`, `maildir`, `rust`, `tui`.

3. **Create the Homebrew tap** repository `github.com/nikitaycs50/homebrew-localimap`
   (the `homebrew-` prefix is required for `brew tap nikitaycs50/localimap`):

   ```sh
   gh repo create nikitaycs50/homebrew-localimap --public \
     --description "Homebrew tap for LocalIMAP"
   ```

4. **Allow the release workflow to update the tap** (optional but recommended):
   create a fine-grained personal access token with *Contents: read & write*
   on `homebrew-localimap`, and save it in the `localimap` repository as the
   Actions secret `HOMEBREW_TAP_TOKEN`. Without it, download `localimap.rb`
   from the release assets and commit it to the tap as `Formula/localimap.rb`.

## Every release

1. Update `version` in `Cargo.toml` and add an entry to `CHANGELOG.md`.
2. `cargo build` (updates `Cargo.lock`), `cargo test`, commit.
3. Tag and push:

   ```sh
   git tag v0.1.0
   git push origin main --tags
   ```

4. The **Release** workflow builds macOS (Apple Silicon + Intel) and Linux
   (x86_64 + ARM64) binaries, creates the GitHub release with archives,
   checksums and a generated `localimap.rb`, and pushes the formula to the tap.

5. Verify:

   ```sh
   brew update
   brew install nikitaycs50/localimap/localimap   # or: brew upgrade localimap
   brew test localimap
   localimap --version
   ```

## Formula files

- `packaging/homebrew/generate-formula.sh` – generates the binary formula from
  the release archives (used by the workflow).
- `packaging/homebrew/localimap.rb` – example output (checksums are filled in by
  the workflow).
- `packaging/homebrew/localimap-from-source.rb` – builds from source with
  `cargo`; the starting point for a future homebrew-core submission.
