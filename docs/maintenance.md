# Maintenance and CLI convenience workflows

[Back to README](../README.md) · [Architecture](architecture.md)

## Clean build outputs

```sh
anyb --clean
anyb --clean -i
anyb --clean --target build-debug
```

`--clean` is a clean-only operation (no configure, build, lint or test).
It uses the same output selection as a normal build: explicit target, existing
or requested isolated directory, then the backend default. Cargo's configured
target (including workspace, environment and Cargo settings) is resolved through
`cargo metadata` in the selected native/Pixi environment. Only that selected
directory is removed; other outputs are left alone. After removing an isolated
directory, pass `-i` again on the next build to recreate it.

Except for Go and BitBake, the selected output directory is removed first whenever the native clean does not
require that directory. Native clean runs in the same execution environment as a build:

| Backend | Clean action |
| --- | --- |
| Go | `go clean ./...` only; preserves module directory and shared caches |
| Cargo | `cargo clean --target-dir <selected target>` |
| CMake | `cmake --build <target> --target clean` if configured |
| Meson | `meson compile -C <target> --clean` if configured |
| Conan | Remove the output folder (including release outputs below it); clean configured nested Meson build first, if present; never purge the Conan cache |
| Autotools | `make clean` in the configured directory if a literal clean target exists, then remove the build directory |
| Make / Just | `make clean` / `just clean` (project must provide the target/recipe) |
| Maven / Lake | `mvn clean` / `lake clean` |
| BitBake | `bitbake -c clean <recipe>...` only; requires `--recipe` and preserves the initialized build directory and its configuration |

Configured Autotools, CMake, Meson and Conan-driven Meson builds are the exception:
their native clean needs the existing configuration, so the wrapper runs it
before deleting the directory. A native clean failure is reported even if
the directory was already removed. If a configured clean fails, ordinary
`--clean` preserves its directory. The wrapper rejects source roots,
protected directories, directories containing Git-tracked files, symlinked
output paths and paths containing `..`. Native tools and project-defined
clean recipes can execute project code and control their own output locations.

`--target` is supported for Autotools, Cargo, CMake, Meson and Conan; `-i` remains
supported for Autotools, Cargo, CMake and Meson. `--clean` supports the structured formats `--json`, `--lua`, and `--xml` (one
`clean` stage), Pixi/native environment selection, and `--cb`. It cannot
be combined with `--install`, `--configure`, `--recursive`, `--update`,
`--latest`, `--mrproper` or custom command profiles.

## Restore a pristine checkout (destructive)

```sh
anyb --mrproper
anyb --mrproper -i
anyb --mrproper --target build-debug
```

**Warning: this permanently discards uncommitted changes, untracked and
ignored files, including local environments and build artifacts.**
`--mrproper` includes the selected backend's `--clean` operation, then cleans
the entire containing Git working copy (even when `--project` names a
subdirectory). It does not change branches or reset to a remote commit:

1. Reset tracked files and the index to the current HEAD using `git reset --hard HEAD`.
2. Run `git clean -xdf` to remove untracked and ignored files and directories.
3. Reset and clean initialized submodules recursively.
4. Force-deinitialize all submodules, clean again, and reinitialize recursively
   using their recorded commits (`git submodule update --init --recursive --checkout --force`).

Unrelated nested Git repositories are deliberately preserved (one force flag
on `git clean`, not two). Reinitialization may need network access and can
fail if required submodule commits cannot be retrieved. No global tool caches
or Git history are purged.

The operation works without a recognized build system and supports all built-in
backends. For BitBake without an explicit recipe, the Git cleanup removes
untracked/ignored outputs inside the repository rather than running a recipe
clean. The source reset proceeds even if backend cleaning fails, but the
overall command reports failure. Invalid explicit output selections are rejected
before source reset. JSON includes a `clean` stage where applicable
and a `mrproper` stage. This switch is Git-only and clean-only, with the same
option restrictions as `--clean`.

## Release build and installation

```sh
build-wrapper --install
```

This validates and installs in release mode without a redundant production
build command. Cargo runs `cargo clippy --release` and
`cargo test --release` first, then
`cargo install --path . --target-dir <target> --profile release --locked`.
Cargo's install command performs the production build itself; the separate
Build stage is reported as Skipped. Test binaries and lint checks may still
require compilation. The locked install uses the dependency versions selected
by validation. CMake configures Release and uses `cmake --install`; Meson
configures `--buildtype=release` and uses `meson install --no-rebuild`.
Meson dependency preparation via Conan also uses the Release host setting.
CMake and Meson reconfigure the selected build directory in release mode,
including existing configurations. Use a separate `--target` if you want to
keep an existing debug configuration.

Conan forces the host setting `build_type=Release` for the single
`conan build --build=missing` invocation, which resolves dependencies and
generates the toolchain itself, and for `conan export-pkg`. It omits the
redundant separate `conan install` setup stage during `--install`.
It publishes the validated package to the local
Conan cache (not a remote), using the same output folder and recipe options.
By default it uses `build/install-release` to avoid reusing a debug build.
An explicit `--target` must point to a release-compatible build directory.
Pass only configure arguments supported by both Conan build and export-pkg.
For example, run `anyb --install` in a library project before building
another project that requires that library.

Install commands use the same execution environment as the validation stages
and the native installation destination (or local Conan cache). Installation is not attempted after
a failure, and an installation failure is reported as a failed stage.
For Autotools and Make, the install stage runs `make install DESTDIR=<target>/stage`
after successful native validation, using the settings supplied by the project
and user rather than assuming a universal release configuration. The Makefile
must honor `DESTDIR`; the wrapper checks that staged files exist before caching.

Go uses native `go vet ./...`, `go test ./...` and `go install ./...` without a wrapper receipt or forced release output directory.

`--install` is supported for Autotools, Cargo, CMake, Meson, Make, Go and Conan Python recipes; it cannot be
combined with `--configure`, `--recursive`, `--commands` or `--no-setup`.
It can be combined with `--update` and `--cb`.

## Copy multiplexer scrollback to the clipboard

Run `build-wrapper --cb` inside a supported terminal multiplexer to run the
normal requested operation and then copy the current pane **including full
scrollback** to the desktop clipboard. With no other build options, `--cb`
uses the same default build/lint/test pipeline and validation cache as a bare
`build-wrapper` invocation. A cache hit still copies the pane without rebuilding.
Use `--cb-only` to copy without building, like `cptx -b` in
[console-tools](https://github.com/witold-k/console-tools).

```sh
build-wrapper --cb                     # validate, then copy
build-wrapper --cb --mux-system rmux   # validate, then copy from rmux
build-wrapper --cb-only                # copy only, no project required
```

The captured byte count, multiplexer and successful clipboard backend are
reported on stderr. Empty captures fail without replacing the existing clipboard.
`--cb` can be combined with other options (including `--update`, `--recursive`,
`--configure` or a structured report format) and copies even on failure. Clipboard errors go to
stderr and preserve an existing nonzero exit code; otherwise they return exit
code 2. Structured stdout remains a single report. `--cb-only` accepts
`--mux-system`, one of `--json`, `--lua` and `--xml`, and `--debug`, but not build options.

| Multiplexer | Detection | Capture command |
| --- | --- | --- |
| tmux | `TMUX` | `tmux capture-pane -p -S -` |
| Zellij | `ZELLIJ` / `ZELLIJ_SESSION_NAME` | `zellij action dump-screen --full` |
| rmux | `RMUX_SESSION`, `RMUX_PANE` or recognizable `TMUX` socket | `rmux capture-pane -p -S -` |
| psmux | `PSMUX_SESSION` (takes precedence over `TMUX`) | `psmux capture-pane -p -S -` |

If rmux only exports a tmux-compatible `TMUX` value that cannot be
distinguished from tmux, specify `--mux-system rmux`; no arbitrary running
multiplexer is guessed. In nested environments, explicit selection is
available. Capture uses the selected multiplexer’s native CLI, and
any missing executable, failed capture or non-UTF-8 pane text is an error.

For tmux-compatible multiplexers, a valid `TMUX_PANE` is passed as an explicit target to avoid capturing another client's focused pane.

Clipboard behavior follows console-tools: Wayland uses `wl-copy`; X11
tries `xclip` then `xsel`. With both displays available, a failed Wayland
backend can fall back to X11. With neither display variable, available
backends are probed in that order. On macOS, `pbcopy` is used; on Windows,
`powershell.exe` and `Set-Clipboard`. The complete text is sent once via
stdin; clipboard subprocess output is not captured because X11 clipboard
owners may fork and retain open descriptors.

## Version-control updates

Updates are opt-in. The wrapper detects the nearest working copy (including
Git worktrees/submodules with a `.git` file) independently of the build system.
Use `--update` before the normal pipeline, optionally specifying a remote:

```sh
build-wrapper --update
build-wrapper --update github
build-wrapper --project ./my-project --update origin --json
build-wrapper --update --vc-system git
```

| VC system | Marker | Default update | With explicit remote/location |
| --- | --- | --- | --- |
| Git | `.git` | `git pull --prune` | `git pull --prune REMOTE refs/heads/CURRENT_BRANCH` |
| Subversion | `.svn` | `svn update` | Not supported |
| Mercurial | `.hg` | `hg pull --update` | `hg pull --update REMOTE` |
| Bazaar | `.bzr` | `bzr pull` | `bzr pull LOCATION` |
| Pijul | `.pijul` | `pijul pull --all` | `pijul pull --all REMOTE` |

Git without an override uses the configured upstream. With an explicit
remote it requests the currently checked-out local branch by its full ref,
not the remote's default branch. Git updates prune stale remote-tracking refs.
When an explicit remote has configured fetch refspecs, the wrapper first
runs `git fetch --prune REMOTE` so stale refs outside the pulled branch
are also removed. Local branches are not deleted. Detached HEAD is rejected
when a remote is given. Git's normal merge/rebase configuration and each VC tool's normal
update behavior apply: the wrapper does not switch branches, force updates,
reset working copies or resolve conflicts on its own. SVN updates its
existing working-copy URL, so an explicit remote is rejected instead of
performing a switch. Remote names/locations are passed as single arguments.

The update runs in the selected project directory using the **host** VC
executable, before build-system detection or Pixi resolution, because the
updated files may change either configuration. The optional update stage
appears before setup in JSON results; without `--update` existing stage
positions are unchanged. If update fails, setup/build/lint/test are not run.
Normal CLI output remains live and the update is captured only in JSON mode.
For Git, the wrapper reports the checked-out branch and full HEAD commit after
the update attempt, including up-to-date checkouts and failed pulls when the
revision can be determined. These lines appear on stderr in live mode and in
the update stage's `stderr` field in JSON mode. Detached HEAD is identified
explicitly.

`--vc-system` is an optional detection override (`hg` and `bzr` are aliases
for `mercurial` and `bazaar`). At the same directory depth, detection prefers
Git, SVN, Mercurial, Bazaar, then Pijul. `--update` is not combined with
`--configure` or `--recursive`: it runs the single-project full pipeline.

## Build the latest remote branch

```sh
anyb --latest
anyb --latest -i
anyb --latest --install
```

`--latest` uses host Git to fetch every configured remote, explicitly retrieving
all branch heads and pruning deleted remote-tracking branches, even with a
narrow fetch refspec or `skipFetchAll`. It neither fetches nor prunes tags.
For non-shallow repositories, up to four remote fetches run concurrently using
[threadpool](https://github.com/witold-k/threadpool),
without updating shared FETCH_HEAD or running concurrent automatic maintenance
or commit-graph writes. Shallow repositories fetch sequentially. Each remote
reports its start, result and elapsed milliseconds.
As each fetch completes, its branch inventory is collected and a strictly newer
safe candidate is checked out immediately. After every fetch succeeds, it
selects the remote branch whose tip commit has the newest **committer timestamp**.
Already-up-to-date branches participate;
this does not mean only refs changed by the latest fetch. Symbolic remote HEAD
aliases are ignored. Ties prefer the upstream and branch name from the initial
checkout, then `origin`, then lexical full ref order, independently of fetch
completion order.

The selected branch is checked out locally and fast-forwarded to the selected
commit when necessary. An already-selected branch at the same commit needs
neither a switch nor a merge. New branches receive tracking configuration. When a
same-named local branch tracks a different remote, a separate local branch
`latest/<remote>/<branch>` preserves the existing tracking branch. An existing
local branch that is ahead of or diverged from its selected remote is rejected
instead of reset or rebased. Tracked changes and detached HEAD also prevent
automatic switching; unrelated untracked files can remain, but Git will not
overwrite conflicting untracked or ignored files.

The wrapper reports the selected remote branch, checked-out local branch and
full commit ID. Completed provisional checkouts remain in place if a later
fetch fails or the user interrupts the command; no build runs after a failed
fetch, switch or fast-forward. Provisional selection can create or advance
additional local tracking branches. After success, normal build detection and
Pixi resolution run on the checked-out branch. JSON includes a `latest` stage before the usual pipeline.
`--latest` is Git-only and cannot be combined with `--update`, `--vc-system`,
`--clean`, `--mrproper`, `--configure` or `--recursive`.
