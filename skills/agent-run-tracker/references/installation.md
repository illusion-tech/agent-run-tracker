# Install the Agent Skill

Install the whole directory so that your agent can use it as a Skill. You can
also read the [Skill](../SKILL.md) directly as a guide. The project you track
needs no Cargo dependency.

## Choose a matching checkout

Pair the Skill from `v0.10.0` with `art 0.10.0`, or take both from the same
reviewed commit. To install the CLI, follow
[Check or install the CLI](../SKILL.md#check-or-install-the-cli). If you built
it from a verified checkout, reuse that checkout as `$src`.

Otherwise, use a Git that supports SHA-256. Set `$rev` to the full commit ID in
the [release notes](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.10.0),
or to another approved commit that contains the Skill. Set `$src` to a new
absolute checkout path outside your project and data repository.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Stop if any command fails or the printed ID differs from `$rev`.

## Direct installation in any Git project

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
