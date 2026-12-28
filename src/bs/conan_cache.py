# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Witold Kaminski
"""Read-only Conan 2 graph and exact cache paths for validation receipts."""
import argparse
import contextlib
import json
import os
import sys

from conan.api.conan_api import ConanAPI
from conan.api.model import PkgReference, RecipeReference
from conan.cli.args import add_common_install_arguments, add_lockfile_args, add_reference_args
from conan.cli.commands.create import _get_test_conanfile_path


def resolve(commands):
    api = ConanAPI()
    records = set()
    installed = None

    def recipe(ref):
        if not ref.revision:
            raise ValueError("unresolved Conan recipe revision")
        path = api.cache.export_path(ref)
        records.add(("recipe", ref.repr_notime(), path))
        # Export sources may not have been downloaded; their absence matters too.
        records.add(("sources", ref.repr_notime(), os.path.join(os.path.dirname(path), "es")))

    def package(pref):
        if not pref.ref.revision or not pref.package_id or not pref.revision:
            raise ValueError("unresolved Conan package revision")
        path = api.cache.package_path(pref)
        records.add(("package", pref.repr_notime(), path))
        return path

    def collect(graph):
        graph.report_graph_error()
        for node in graph.nodes:
            pyrequires = getattr(node.conanfile, "python_requires", None)
            if pyrequires is not None:
                for ref in pyrequires.all_refs():
                    recipe(ref)
            if node is graph.root:
                continue
            if node.recipe != "Cache":
                raise ValueError("non-cache Conan recipe: " + str(node.ref))
            recipe(node.ref)
            if node.binary == "Skip":
                continue
            if node.binary != "Cache":
                raise ValueError("non-cache Conan binary: " + str(node.ref))
            package(PkgReference(node.ref, node.package_id, node.prev))

    for command in commands:
        action = command[0]
        if action not in ("build", "install", "export-pkg"):
            raise ValueError("unsupported Conan command")
        parser = argparse.ArgumentParser(allow_abbrev=False)
        parser.add_argument("path", nargs="?", default=".")
        parser.add_argument("-of", "--output-folder")
        parser.add_argument("--build-require", action="store_true")
        parser.add_argument("-tf", "--test-folder")
        parser.add_argument("-sb", "--skip-binaries", action="store_true")
        parser.add_argument("-g", "--generator", action="append")
        parser.add_argument("--envs-generation")
        add_common_install_arguments(parser)
        add_reference_args(parser)
        add_lockfile_args(parser)
        args = parser.parse_args(command[1:])
        if (args.update or args.remote or args.lockfile_overrides or args.lockfile_out
                or args.skip_binaries or any(b not in ("missing", "never") for b in (args.build or []))):
            raise ValueError("Conan options require full validation")
        cwd = os.getcwd()
        path = api.local.get_conanfile_path(args.path, cwd, py=True if action == "export-pkg" else None)
        lock = api.lockfile.get_lockfile(lockfile=args.lockfile, conanfile_path=path,
                                        cwd=cwd, partial=args.lockfile_partial)
        api.lockfile.check_lockfile_config(lock)
        host, build = api.profiles.get_profiles_from_args(args)
        graph = api.graph.load_graph_consumer(path, args.name, args.version, args.user,
                                              args.channel, host, build, lock, [], None,
                                              is_build_require=args.build_require)
        graph.report_graph_error()
        api.graph.analyze_binaries(graph, args.build, remotes=[], update=None, lockfile=lock)
        collect(graph)
        if action != "export-pkg":
            continue

        root = graph.root
        ref = api.list.latest_recipe_revision(RecipeReference.loads(str(root.ref)))
        recipe(ref)
        pref = api.list.latest_package_revision(PkgReference(ref, root.package_id))
        installed = package(pref)
        # Match export-pkg's test_package resolution, including independent
        # test-only host/build requirements. Never run or install the test here.
        folder = (getattr(root.conanfile, "test_package_folder", None)
                  if args.test_folder is None else args.test_folder)
        test_path = _get_test_conanfile_path(folder, path)
        if test_path:
            if lock:
                lock = api.lockfile.update_lockfile_export(lock, root.conanfile, ref, args.build_require)
                root.ref = ref
                lock = api.lockfile.update_lockfile(lock, graph, args.lockfile_packages,
                                                   clean=args.lockfile_clean)
            test_root = api.graph.load_root_test_conanfile(test_path, ref, host, build,
                                                          remotes=[], update=None, lockfile=lock)
            test_graph = api.graph.load_graph(test_root, host, build, lockfile=lock,
                                              remotes=[], update=None)
            test_graph.report_graph_error()
            api.graph.analyze_binaries(test_graph, None, remotes=[], update=None, lockfile=lock)
            collect(test_graph)
    return {"records": sorted(records), "installed": installed}


# Recipe methods and Conan can write diagnostics; reserve stdout for the scope.
with contextlib.redirect_stdout(sys.stderr):
    scope = resolve(json.loads(sys.argv[1]))
print(json.dumps(scope))
