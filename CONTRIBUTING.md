# Helping with Reze

Thank you. You do not need to know the whole project.

## Report a problem

[Open an issue](https://github.com/finalpantasy/reze-3d/issues/new/choose) with:

1. The smallest `.rz` script that shows it.
2. The command you ran and what it printed.
3. What you expected instead. A picture helps when it is about looks.
4. The output of `reze --version` and `reze doctor`. Remove anything private first, such as folder names.

## Change the code

1. Pick one job. The [README](README.md#where-we-need-help) has a list with a place to start and a finish line for each. Say in an issue that you are on it.
2. Start from the newest `main`.
3. Build and test the crate you changed:

   ```sh
   cargo build --profile fast -p reze-daemon --bin reze
   cargo test -p reze-geom        # the crate you changed
   ```

4. Open a pull request against `main`.

## What gets merged

- **One subject per pull request.** Small ones are looked at first.
- **A test that fails before your change and passes after it.** Say which one it is.
- **No limit made looser to get a test through.** If a limit is wrong, explain why.
- **Rust for tools and tests.** Please do not add Python.
- **A picture for anything visible,** before and after, from the same camera.
- **Numbers with their method:** the machine, how many runs, and the command.
- **Do not run `cargo fmt` over the project.** It rewrites files you did not touch.
- **Nothing private** in files or commits: no names, email addresses or folder paths.

New words in the language also need a line in `docs/words.md`, and a command an AI can use.

## Code from elsewhere

Say where it came from and under which license. MIT, Apache 2.0, BSD and similar are fine, and are credited in [THIRD-PARTY.md](THIRD-PARTY.md). We cannot take GPL code.

## Work with an AI

You are welcome to. Most of Reze was written that way. Point your agent at [AGENTS.md](AGENTS.md), and check what it made before you send it.

By contributing you agree that your work is licensed under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), as the user chooses.
