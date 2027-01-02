# Validation and installation receipts

[Back to README](../README.md) · [Architecture](architecture.md)

## Incremental validation and installation

The CLI reuses the last successful validation for an unchanged built-in
pipeline. This is separate from the backend's own incremental compilation:
Cargo, for example, can reuse object files but would otherwise run every test
and reinstall on every invocation.

```sh
anyb --install                 # validate and install
anyb --install                 # reuse the successful validation if still current
anyb --update --install --cb    # update, then validate/install only if stale
anyb --latest --install         # select the latest branch, then validate/install
anyb --force --install          # run every configured stage regardless of receipt
anyb -r --force                # force validation of every discovered project
anyb --no-cache --install       # execute without wrapper fingerprints or a new receipt
anyb -r --no-cache             # bypass wrapper validation caching for every project
anyb --clean -i                # invalidate validation and remove isolated output
```

A hit reports `Nothing to do.` in live mode and the previously executed stages
as `"up_to_date"` in JSON. Optional stages that were skipped remain skipped; a
cache hit does not replay old stdout/stderr. Version-control operations still
run every time they are requested. Configure-only operations and explicitly
forced setup (`--setup always`) always execute. Go always uses its native build, module and test caches; it neither reads nor publishes wrapper validation receipts because native output placement and external workspace/module inputs are not represented by these receipts.

### What the receipt verifies

Each source project stores its last-successful receipt under the selected
build output directory, in `<output>/.build-wrapper-cache/<project-id>/state.json`.
The project-specific directory keeps receipts distinct when multiple projects
share a target. The cache no longer adds files to the source root, and old
source-root receipts are discarded on upgrade. The wrapper does not edit Git
configuration or ignore rules. The receipt contains SHA-256 digests and stage statuses, not
source content, raw environment variables or captured command output.

Content fingerprints use a bounded sampled SHA-256 hash (`bs/hash.rs`): the file
length and the hashes of its first, middle and last 1 KiB. Files of at most
3 KiB are hashed completely. Metadata (size, timestamps and Unix change
metadata) is also checked; edits outside the sample regions are not guaranteed
to be detected if metadata remains unchanged. This is a freshness heuristic,
not a full-file integrity hash. The running wrapper executable retains a full
content digest once per invocation for reliable self-install identity. Output
and dependency inventories that previously used metadata-only checks still
do so. On Unix, a per-project sample memo in
`<output>/.build-wrapper-cache/<project-id>/samples-v1.json` reuses sampled content digests when
current file identity, permissions, size, modification and change timestamps
match. Very recent files are always reread; other platforms read samples as
before. A missing or corrupt memo is ignored. This optimization applies to
all backends, including installed artifacts. The memo contains paths, stamps
and digests, not file contents. Declarative Conan configuration/profiles and
Pixi package records use memoized full-content digests and permissions instead
of modification timestamps, so identical rewrites do not invalidate validation.
Source files, tool executables and Conan extension code retain metadata checks.

- Project source files (including uncommitted and ignored inputs), Git state
  and recursive submodule revisions; known workspace configuration and
  lockfiles. Native Conan projects nested inside a larger Git checkout
  (for example a generated CIDE recipe) scan only their own source directory,
  including declared local recipe directories and their own submodules.
  The enclosing Git HEAD/branch and known ancestor configuration remain
  conservative inputs, but unrelated sibling file edits and broken links
  no longer disable caching. Dangling optional links inside a Conan source
  directory are tracked as absent targets; resolving or changing a link
  invalidates the receipt. External directory symlinks remain unsupported.
  Cargo's offline metadata also resolves local path dependencies.
  Its dependency scan is restricted to the current package (or default
  workspace members) and the resolved transitive dependencies; missing graph
  information falls back to all packages. Shared repository source trees,
  workspace configuration and the workspace lockfile remain conservative
  inputs. If foreign-platform dependencies are unavailable offline, it retries
  with the compiler host and configured target triples. If that still fails,
  it retries the filtered metadata with `--locked` so Cargo can repair missing
  dependency metadata without changing the lockfile. The configured Cargo
  offline policy is respected. An unavailable or invalid dependency graph still
  prevents validation reuse, with Cargo's error included in the diagnostic.
- The selected backend, target directory, full resolved pipeline and options,
  execution environment, wrapper binary identity, tool executable metadata,
  and selected Rustup/Elan toolchain versions.
- The output inventory (file paths, size, permissions and modification/change
  timestamps), plus the local dependency-cache inventory for Maven and
  Conan-driven builds. Cargo retains native debug/release and cross-target
  profile trees, root files and symlinks. When those conventional directories
  are present, unrelated real top-level directories are excluded; symlinks
  into them from retained output trees still prevent receipt creation. An
  unfamiliar layout falls back to the full output inventory.
- On installation: Cargo's matching path-package registry entry and installed
  binaries, CMake's installation manifest, Meson's installation log or
  Conan's local package-store inventory.

Receipts are written atomically after successful execution, only when source
and configuration fingerprints remain stable before and after the pipeline.
The wrapper's full executable digest is recorded separately from these
inputs. For a successful Cargo self-install only, the receipt is bound to
the new executable in the exact running wrapper's installation path,
verified against the matching path-package installation registry. The next
invocation still checks the schema, crate version, pipeline, all other
inputs, output inventory and installation evidence. An unrelated wrapper
replacement invalidates the receipt as before. Older receipt schemas are
invalidated once when upgrading.
A forced or stale run removes the old receipt before execution. Failure,
missing output/installation evidence, changed inputs, a corrupt receipt or
an unreadable fingerprint is a cache miss. Normal CLI output reports unavailable input probes and receipt-save failures.
With `--debug`, each cache scan reports separate timings for environment, wrapper identity, toolchain,
Git state, Cargo metadata and dependency discovery (Cargo only), configuration,
source files (including sampled/reused counts), build outputs, backend
dependency stores and installation evidence. Conan resolves the selected host, build and test-package dependency graphs
locally, using the Conan 2 Python API in the build environment. Only their exact
recipe and package revisions and the exported project package are inventoried;
unrelated packages, the global cache index and transient work trees are not
scanned. If the graph cannot be resolved locally, caching is disabled for that
run rather than falling back to an unbounded scan. A
dangling symlink in a published Conan inventory is recorded as such; an
unreadable inventory fails conservatively with the affected path.
Output inventories remain conservative: unrelated artifacts in a shared
build profile can trigger a cache miss. Independent data directories under
Cargo's target root (for example saved experiment reports or qualification
inputs) do not affect receipts when a conventional Cargo layout is present.
Prefer a per-project output directory (for example `-i` for Cargo, CMake or
Meson) to avoid shared-output invalidations.
Use `--debug` to display cache diagnostics (including hit/miss and phase timings).
Without it, a cache hit reports a single `Nothing to do.` line after detection
and any requested version-control operations.
Debug diagnostics go to stderr in live mode and to the top-level `debug` field with a structured report format. On a Conan
cache miss the profile and local remote configuration are initialized before
fingerprinting the inputs to recipe export, setup, build and test. Genuine
changes during execution still prevent saving the receipt; `--debug` identifies
the first differing input section and changed environment variable names or
file paths, never environment values. Other initial configuration or dependency
lockfile creation can require one additional validation before a receipt is
reusable. `--clean`, `--mrproper`, custom commands and configure-only runs
invalidate the affected project's receipt. `--force` executes the pipeline and
can replace its receipt with a new successful result. Native incremental
compilation remains enabled; `--force` is not a full clean rebuild.

Use `--no-cache` to bypass the wrapper's validation cache entirely: no receipt
lookup, input/output fingerprinting, cache-specific dependency probes or new
receipt publication. The selected old receipt is invalidated before the
pipeline so that a later ordinary invocation does not reuse it, even after a
failed uncached run. If the receipt location cannot be resolved or removed,
the wrapper reports an invalidation warning and still runs natively.
`--no-cache` also takes precedence over `--force` when both are supplied.
Neither switch deletes native build artifacts or disables the native build
tool's own caching, dependency resolution or incremental compilation.
Container execution, custom command profiles, configure-only and test-only
operations already bypass validation receipt reuse.

### Backend coverage

| Backend | Output evidence | Installation evidence |
| --- | --- | --- |
| Cargo | Resolved target directory, scoped to native/cross-target Cargo profile trees and root files/links when recognizable | Matching local-package record and binaries |
| CMake | Selected build directory | Installed files from `install_manifest.txt` |
| Meson | Selected build directory | Installed files from `meson-logs/install-log.txt` |
| Conan | Selected output folder and local package inventory | Local Conan package store |
| Maven | Conventional/selected output directory and local repository inventory | Not supported |
| Autotools | Configured build directory | Files under `<target>/stage` |
| Make | Conventional/selected output directory and newly produced Git-ignored outputs recorded by a successful run | Files under `<target>/stage` |
| Just | Conventional/selected output directory | Not supported |
| Lake | `.lake/build` | Not supported |
| BitBake | Initialized build's `TMPDIR` (default `tmp`) and literal layer paths | Not supported |

The receipt is a local freshness optimization, not a hermetic build system.
A backend with no identifiable nonempty output directory, dynamic or
unreadable inputs, or an installation that cannot be located executes normally.
Custom JSON command profiles and direct library `BltRunner` calls remain
uncached because their output contracts are unknown. Remote dependency updates,
arbitrary build-script inputs outside the known roots, external services,
system libraries and test fixtures controlled by external processes cannot
be exhaustively observed. Use `--force` after such changes or for an independent
validation. Concurrent source changes, clean operations or native builds
outside build-wrapper are not coordinated by the receipt lock.
