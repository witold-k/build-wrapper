# Compiler diagnostics

[Back to README](../README.md) · [Architecture](architecture.md)

## Structured compiler diagnostics

Choose one of `--json`, `--lua` or `--xml`. All three capture the same
report (including stages, diagnostics, notes, backtraces, errors and debug
information) and emit exactly one document on stdout, with no separate
stderr. The native exit status is unchanged. The flags are mutually
exclusive. Combining one with `--erroronly` suppresses child stdout fields
but retains compiler diagnostics.

```sh
pb --json --erroronly > report.json
pb --lua --erroronly > report.lua
pb --xml --erroronly > report.xml
```

Lua output is a Lua 5.1+ compatible chunk returning a table, usable by
Lua-based editors (including LuaJIT/Neovim) without a JSON decoder:

```lua
local report = assert(loadfile("report.lua"))()
for _, stage in ipairs(report.stages or {}) do
  for _, diagnostic in ipairs(stage.diagnostics or {}) do
    print(diagnostic.file, diagnostic.line, diagnostic.column, diagnostic.message)
  end
end
```

Arrays have one-based numeric keys. JSON nulls become Lua `nil` (absent
fields or array slots), and empty objects and arrays both become empty
tables. Load only trusted reports, as Lua chunks are executable.

XML is a UTF-8 document with root `report`, named object fields, `item`
elements for array entries and a `type` attribute (`object`, `array`,
`string`, `number`, `boolean`, or `null`). The XPath
`/report/stages/item/diagnostics/item` selects individual diagnostics using
Java's standard XML APIs. Nulls use empty elements with `type="null"`.
Arbitrary keys that cannot be element names use `field` with a `key`
attribute. Strings containing characters prohibited by XML 1.0 are encoded
as UTF-8 hex with `encoding="hex-utf8"` (or `key_encoding` for keys), so
even raw compiler output containing NUL is retained. Ordinary compiler
messages are escaped XML text and need no special decoder.

No Lua or XML runtime dependency is used by build-wrapper.


Captured Cargo build, check, Clippy, test and rustc stages request Cargo's
native JSON messages in the existing command, including when using Pixi,
Docker or Podman. Standard toolchain selectors (for example
`cargo +stable check`) and recognized Cargo global options before the
subcommand (for example `--color never`) are preserved. Custom Cargo
aliases and unrecognized command prefixes are not guessed.
Live output, explicit non-JSON compiler formats and Cargo install (which
does not support this option) remain unchanged. No additional compiler invocation is performed.

A stage with compiler messages has an additive `diagnostics` array. The
existing `stdout`, `stderr`, exit status and error fields remain available
(normal captured Cargo stdout now contains its native JSON events).
Each diagnostic includes its severity, compiler code, message, absolute
primary file path, one-based line and column, labeled locations and child
notes. Unresolved or virtual relative paths have a null `file` and retain
the compiler's original name in `locations[].reported_file`. Absolute paths
reported by the compiler may refer to remapped or unavailable source files.

### Unified compiler backtrace

Each diagnostic also exposes an ordered `backtrace` array, independent of
the language and build backend. The primary error stays in the existing
`message`, `file`, `line` and `column` fields; `locations`, `children`,
`dependencies`, `symbols` and `rendered` remain available. For example, a
C++ diagnostic may contain:

```json
{
  "message": "request for member 'missing' in 'x'",
  "file": "/project/include/inner.hpp",
  "line": 1,
  "column": 39,
  "backtrace": [
    {
      "kind": "template_instantiation",
      "message": "required from here",
      "file": "/project/main.cpp",
      "reported_file": "main.cpp",
      "line": 2,
      "column": 19
    }
  ]
}
```

This is compiler-reported context, not a reconstructed call graph. Each frame
has its own message, resolved filename, original reported filename and
one-based line/column. Missing or unresolved information is represented by
`null` (including notes without a source position); a symbol candidate is
never substituted for a source location. An empty array means no recognized
backtrace was reported. Older JSON reports without `backtrace` deserialize
with an empty array.

| Frame kind | Evidence |
| --- | --- |
| `macro_expansion` | Rust macro invocation spans, GCC/Clang expansion notes |
| `macro_definition` | Rust macro definition spans, when supplied |
| `template_instantiation` | GCC instantiation/required-from context and Clang instantiation notes |
| `include` | GCC/Clang include stack |
| `related_location` | Compiler-reported secondary locations and located notes |
| `stack_frame` | Textual Rust compiler panic or Java compiler/annotation-processor stack frames |
| `compiler_context` | Other compiler context and notes, including exception causes |

Rust expansion frames follow the compiler's nested invocation chain, from
inner to outer, with definition frames inserted beside the corresponding
invocations. C/C++ prefix context and subsequent notes retain their
reported order. Java compiler exceptions and Rust compiler panics with
recognized stacks are independent diagnostics, not automatically associated
with a previous unrelated error. Ordinary application/test panics and
exceptions are not classified as compiler failures. Separate captured
streams are parsed independently; the wrapper cannot recover ordering across
streams or context omitted, truncated or interleaved by the build tool.
Java stack frames often provide only a basename and line number; unresolved
external/JDK frames keep the reported basename and a null resolved path.

Retrieve only the unified diagnostics with:

```sh
build-wrapper --force --json --erroronly | jq '[.stages[].diagnostics[]?]'
```

No extra compiler runs, compiler flags for backtrace generation, source
analysis, Tree-sitter dependency or runtime dependency are added to obtain
these frames. The wrapper parses the information already emitted; live
output and validation-cache behavior are unchanged.

The shared `dependencies` object records scope, direct and transitive paths,
and completeness. Rust compiler messages do not provide a file dependency
graph. Existing dep-info records with an absolute, matching crate root may
provide a flat compilation-unit dependency list; otherwise the scope is
unavailable. Rust dependency completeness is always false.

Java diagnostics recognize Maven's `file.java:[line,column]` and plain
javac's `file.java:line: error:` messages on either captured stream,
including forwarded Meson/Make/other backend output. Symbol and location
notes are retained. The resolver also follows uniquely resolved explicit Java imports through local
source files and provides partial direct and transitive paths (`scope: "file"`).
Wildcard package imports, implicit types, generated and external dependencies
are not fully captured; missing evidence remains unavailable.

Rust and Java unresolved symbols are resolved in a bounded source inventory
using the same pinned symbol resolver, without Cargo metadata, cargo-expand,
Maven queries or compilation. Java includes nonstandard source roots within
the inventory. Candidate files are syntactic matches, not proof of binding,
and may be incomplete for generated or external sources.

C/C++ diagnostics use the existing GCC/Clang-style source-located messages
from either subprocess stream, regardless of the build system (including
Meson, CMake, Conan, Make, Just, BitBake, Maven native builds, Cargo native
build scripts, Lake and custom commands). ANSI colors and common build-tool
prefixes are handled; unresolved or ambiguous source paths remain null.
An ambiguous C-compatible header uses language `c_or_cpp`. Where the
compiler is not identifiable from its output or executable, the compiler
is labeled `gcc_or_clang`. A missing column is null at the diagnostic level
and zero in the location record.

### Verilog/SystemVerilog (Yosys)

Yosys errors and warnings use the same diagnostic schema
(`language: "system_verilog"`, `compiler: "yosys"`). This includes native
`file.sv:line: ERROR: ...` output, embedded `at file.sv:line` positions,
and source-located messages with explicit columns. HDL extensions
`.sv`, `.svh`, `.v` and `.vh` are recognized. Related source-located notes
are retained in `children` and `backtrace`. Unlocated synthesis or hierarchy
errors retain the message but have null file, line and column and empty
locations. Generic unlocated messages are attributed to Yosys only when the
command or captured log identifies it; quiet, mixed build-tool output may
omit that evidence. HDL semantic symbol/dependency lookup is not performed.

For a standalone Yosys workflow use the existing custom command profile
(`commands.json`):

```json
{
  "build": {
    "program": "yosys",
    "args": ["-p", "read_verilog -sv rtl/top.sv; hierarchy -check -top top; synth"]
  }
}
```

```sh
build-wrapper --commands commands.json --json --erroronly --no-cache
```

Yosys remains responsible for reading, elaborating and synthesizing the design.
No new backend, compiler flags or runtime dependency are added.

### Go

Go's native compiler and vet messages use `language: "go"` and
`compiler: "go"`, including `file.go:line:column: message` and
`go.mod`/`go.work` locations. Untagged compiler messages default to error;
related declarations and argument-list notes appear in children and
backtrace. Missing positions remain unknown. Native Go JSON build-output
events, if explicitly enabled by a command, are interpreted per import path
without treating TestEvent application output as a compiler error.
The standard Go profile does not force any diagnostic flags. No Go symbol
indexing, dependency reconstruction or Go subprocess is performed by the
resolver.

All compiler-output parsing, severity and message extraction, source-position
normalization, note association, compiler backtrace assembly, source inventory,
symbol resolution and dependency analysis live in the existing
[`symbol_to_source_resolver`](https://github.com/witold-k/symbol_to_source_resolver)
library. Its `diagnostics::parse` API receives captured stdout/stderr and the
observed executable, arguments and working directory. It returns stage-free
diagnostics and never executes a compiler or build tool.

Build-wrapper owns only execution, capture policy (including Cargo JSON
format selection), association of the returned diagnostic with its build
stage, and reporting. The public Rust diagnostic fields, nested types and
flat JSON schema (including `stage`) are preserved. The resolver is pinned with `default-features = false` so its optional Cargo and Maven project discovery dependencies are not compiled. No additional subprocess is needed for parsing. C/C++, Java and source-located
Yosys and Go diagnostics share one lazily discovered source inventory per captured stage; Cargo
retains its own inventory when its reported crate roots or stream evidence
differ, so unrelated paths cannot change existing resolution results.
No inventory is discovered for quiet stages with no recognized diagnostics.
Include stacks and related notes are scoped to contiguous compiler context;
unrelated output cannot carry a stale include stack or Java symbol detail into another error. Java diagnostic records are deduplicated after context and caret collection, and symbol and import queries share parsed declaration facts.
The environment adapters identify the underlying command for Cargo JSON
capture without changing the configured command or validation fingerprint.

When diagnostics occur, bounded read-only discovery in the project and
observed/selected build directories looks for existing Make-style `.d`
files, Ninja v4 `.ninja_deps` logs and compilation-database working
directories. Matching dependency records provide absolute paths in
`dependencies.transitive`, with `scope: "compilation_unit"`, the
`compilation_unit` source path and the contributing `evidence` files.
They are flat dependency records, not direct include edges: `direct` is
empty, and `complete` remains false because records can be stale, omit
system headers, or originate from an earlier successful build. Conflicting
records are not combined. A header diagnostic only uses a translation
unit identified by its include stack, not arbitrary objects that include it.
No compiler flags, build commands, configuration, or cache receipts are
changed to obtain diagnostics. Missing records (including first-build
failures, inaccessible external recipe directories or unsupported
dependency formats) leave dependency scope unavailable. No additional
compiler, configure, dependency-generation, or build subprocess is run.
For compiler messages naming unresolved symbols and GNU-style undefined
link references, the resolver uses the existing source inventory and observed
dependency paths. The `symbols` array contains each queried name and absolute
`candidate_files`. This is bounded, batched, syntactic lookup, not verified
name binding or overload resolution; candidates never replace the actual
diagnostic file and never count as dependencies. No compilation database
is required and no compiler or build subprocess is called by the resolver.
Live output retains its existing behavior.

### Partial enrichment

A diagnostic includes the optional boolean `enrichment_truncated: true` when
the resolver reaches a discovery, source-byte, dependency-artifact or Rust
indexing safety limit. The flag is omitted when false, and older JSON reports
without it deserialize as false. It refers to the bounded enrichment pass,
not to the severity or validity of the compiler message. Available candidates
and compiler-reported locations are retained; missing candidates are not proof
that a symbol is absent. A false or absent flag is not an exhaustive semantic
analysis guarantee. The resolver prioritizes source discovery independently
of generated output discovery and bounds repeated Rust module-alias expansion.
See the [resolver architecture](https://github.com/witold-k/symbol_to_source_resolver/blob/70bcd16574c5c3de6a274bf1c7aa3b6e74925984/docs/architecture.md)
for exact limits.

Cargo JSON message formatting is applied only to the actual subprocess, never to the
cached pipeline commands. Cache hits do not execute or replay diagnostics;
use `--force` or `--no-cache` when fresh diagnostics are required (the native build tool may still reuse its own incremental artifacts).
