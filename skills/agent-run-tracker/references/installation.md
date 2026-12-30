# Install the Agent Skill

Install the whole directory so that your agent can use it as a Skill. You can
also read the [Skill](../SKILL.md) directly as a guide. The project you track
needs no Cargo dependency.

## Choose a matching checkout

Pair the Skill from `v0.13.0` with `art 0.13.0` or take both from the
same reviewed commit. Check the project's pin before installing anything.
Get the commit from the [release notes](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.13.0).
A source checkout requires Git with SHA-256 support.

## Install a prebuilt binary

Download or install only with authorization, and do not replace an existing
executable without permission. Each GitHub Release attaches binaries that the
release workflow built from the release commit. GitHub attests each archive
and the executable in it, which proves where a binary came from.

```sh
cargo binstall --strategies crate-meta-data agent-run-tracker@0.13.0
```

ART officially supports Linux and Windows. Releases include binaries for
Linux (`x86_64` and `aarch64`, glibc 2.35 or later) and Windows (`x86_64`).
The command installs only the attached executable. It fails on other targets
or before the release is public. Without `--strategies`, it may build from
source instead. It checks no attestation, so verify the installed file
against the pinned commit `$commit`.

```sh
gh attestation verify "$(command -v art)" --repo illusion-tech/agent-run-tracker \
  --signer-workflow illusion-tech/agent-run-tracker/.github/workflows/release.yml \
  --source-digest "$commit"
```

In PowerShell, pass `(Get-Command art).Source` as the file. The command reads
the attestation from GitHub, so `gh` must be installed and logged in. If it
cannot run, the match is not confirmed. A verified executable reports `source`
`git` and that commit, so it also matches by the rules above.

## Install from source

On macOS, you can try a source build with the user's permission. ART
provides no prebuilt binaries, routine CI checks or compatibility
guarantees for that platform.

From crates.io:

```sh
cargo install agent-run-tracker --version 0.13.0 --locked
art --version
```

A crates.io package records no source commit because of
[Cargo's SHA-256 Git limitation](https://github.com/rust-lang/cargo/issues/14942).
If the project requires a reviewed commit, build that commit with Cargo and a
Git that supports SHA-256. Set `$rev` to the approved full commit ID and
`$src` to a new absolute checkout path outside the business and data
repositories. Stop on any error.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Build only if the printed ID equals `$rev`:

```sh
cargo install --locked --path "$src"
art --version
```

Check that the installed binary is on `PATH` and reports the expected version.

## Direct installation in any Git project

If you installed a binary, use the [checkout commands](#install-from-source)
to obtain the matching Skill. Verify `$rev` and stop before `cargo install`.
Reuse a source checkout only after verifying its commit.

Copy the entire `skills/agent-run-tracker` directory from the checkout into a
skill directory that your agent reads. In a POSIX shell, with `$skills` set to
an existing user-level or project-level skill directory:

```sh
test -d "$skills" && test ! -e "$skills/agent-run-tracker" &&
  cp -R "$src/skills/agent-run-tracker" "$skills/"
```

The command does nothing if the Skill is already there. Review an existing
installation before you replace it. Check that `agent-run-tracker/SKILL.md` and
its `references/` are present. The installed copy works without the checkout,
Symposium or a Cargo workspace.

## Optional Symposium distribution

In an existing Symposium setup, add this entry to the user configuration, with
the absolute path of the `skills/` directory in the pinned checkout. Keep the
checkout for later syncs.

```toml
[[registry]]
name = "art-local"
path = "<checkout>/skills"
```

In the Cargo workspace that should use the Skill, confirm the registry source,
enable the Skill and check its state:

```sh
symposium status
symposium use agent-run-tracker
symposium status
```

With Symposium 0.7.0, this [standalone registry skill](https://symposium.dev/reference/plugin-source.html)
stays dormant until it is [enabled by name](https://symposium.dev/reference/symposium-use.html).
The package defines no hooks or MCP servers, but Symposium itself syncs agent
settings and can register its own hooks. If you do not want those changes, use
direct installation.

## Compose with project policy

Installing the Skill, authorizing collection in a project and publishing data
are separate decisions. A repository's own Skill can delegate with a short
instruction such as:

> Check this project's local tracking preference. If enabled, provide the
> approved repository key, data root and task to the `agent-run-tracker`
> Skill. Apply this project's commit rules to the returned ID. Follow local
> policy for missing adapters and obtain authorization before external
> issue creation or publication.
