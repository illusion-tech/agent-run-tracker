# Install the Agent Skill

The [run workflow](../SKILL.md) also works as a guide you can read directly.
If you want your agent to use it as a Skill, install the entire directory.
The project you track needs no Cargo dependency.

## Choose a matching checkout

Pair the Skill from `v0.8.0` with `art 0.8.0`, or build and install both
from the same reviewed commit. Check `art --version` and follow the
[CLI installation instructions](../SKILL.md#check-or-install-the-cli) for a
source build. Reuse that verified checkout as `$src` if you already have it.

Otherwise, use Git with SHA-256 support. Set `$rev` to the full commit ID
recorded in the [release notes](https://github.com/illusion-tech/agent-run-tracker/releases/tag/v0.8.0)
or another approved commit containing the Skill. Set `$src` to a new absolute
checkout path outside your project and data repository.

```sh
git clone --no-checkout https://github.com/illusion-tech/agent-run-tracker.git "$src"
git -C "$src" switch --detach "$rev"
git -C "$src" rev-parse HEAD
```

Stop if any command fails or the printed ID differs from `$rev`.

## Direct installation in any Git project

Copy the entire `skills/agent-run-tracker` directory from that checkout into
a skill directory your agent reads. For example, if `$skills` names an
existing user-level or project-level skill directory, use the following
POSIX shell command. Review any existing installation before replacing it.

```sh
test -d "$skills" && test ! -e "$skills/agent-run-tracker" &&
  cp -R "$src/skills/agent-run-tracker" "$skills/"
```

Check that `agent-run-tracker/SKILL.md` and its `references/` are present.
The installed copy works without the checkout, Symposium or a Cargo workspace.

## Optional Symposium distribution

For an existing Symposium setup, add the following entry to its user
configuration. Substitute the absolute path to the pinned checkout's
`skills/` directory. Keep the checkout available for future syncs.

```toml
[[registry]]
name = "art-local"
path = "<checkout>/skills"
```

From the intended Cargo workspace, confirm the registry source in
`symposium status`, enable the Skill and check its state.

```sh
symposium status
symposium use agent-run-tracker
symposium status
```

With Symposium 0.7.0, this [standalone registry skill](https://symposium.dev/reference/plugin-source.html)
stays dormant until [enabled by name](https://symposium.dev/reference/symposium-use.html).
The package defines no hooks or MCP servers. Symposium itself syncs agent
settings and can register its own hooks. Use direct installation if those
changes are unwanted.

## Compose with project policy

Installing the Skill, authorizing collection in a project and publishing
data are separate decisions. A repository Skill can delegate with a short
instruction like this.

> Check this project's local tracking preference. If enabled, provide the
> approved repository key, data root and task to the `agent-run-tracker`
> Skill. Apply this project's commit rules to the returned ID. Follow local
> policy for missing adapters and obtain authorization before external
> issue creation or publication.
