#!/usr/bin/env python3
"""Merge the dependency versions of a deps snapshot into the working tree, entry by entry.

A snapshot is a commit made by `nix flake update` and `cargo update` on top of a commit of master,
its base. For each flake input and for Cargo.lock as a whole, the snapshot's version is taken if
master's version is the one in the base or in an earlier snapshot, which a previous merge brought
in; otherwise it was changed by hand, and is kept.
A version in an earlier snapshot is never newer than the one in this snapshot.

Usage: merge-deps-snapshot.py <snapshot>

Afterwards, run `nix flake lock` to reconcile flake.lock with flake.nix, and
`cargo update --workspace` to make Cargo.lock match the Cargo.toml of master.

Cargo.toml is not raised, so a major version of a crate is never taken.
"""

import json
import subprocess
import sys
import tomllib
from pathlib import Path

FLAKE_LOCK = "flake.lock"
CARGO_LOCK = "Cargo.lock"


def show(rev, path):
    return subprocess.run(["git", "show", f"{rev}:{path}"], capture_output=True, check=True).stdout


def canonical(lock, node_id):
    """The node with its inputs resolved recursively, independent of node ids."""
    node = lock["nodes"][node_id]
    inputs = {
        name: target if isinstance(target, list) else canonical(lock, target)
        for name, target in node.get("inputs", {}).items()
    }
    return {**node, "inputs": inputs}


def merge_flake_lock(base, earlier, snapshot):
    lock = json.loads(Path(FLAKE_LOCK).read_text())
    snapshot_lock = json.loads(show(snapshot, FLAKE_LOCK))
    known_locks = [json.loads(show(rev, FLAKE_LOCK)) for rev in [base, *earlier]]
    nodes = {}
    copied = {}

    def add(node, hint):
        node_id, n = hint, 1
        while node_id in nodes:
            n += 1
            node_id = f"{hint}_{n}"
        nodes[node_id] = node
        return node_id

    def copy(source, node_id):
        key = (id(source), node_id)
        if key not in copied:
            node = dict(source["nodes"][node_id])
            if "inputs" in node:
                node["inputs"] = {
                    name: target if isinstance(target, list) else copy(source, target)
                    for name, target in node["inputs"].items()
                }
            copied[key] = add(node, node_id)
        return copied[key]

    def child(source, node_id, name):
        """The node of the input, unless it is absent or follows another."""
        if node_id is None:
            return None
        target = source["nodes"][node_id].get("inputs", {}).get(name)
        return target if isinstance(target, str) else None

    # known_ids holds the node at the same place in each of known_locks
    def merge(known_ids, snapshot_id, node_id):
        node = lock["nodes"][node_id]
        if snapshot_id is None:
            return copy(lock, node_id)
        known = [canonical(source, i) for source, i in zip(known_locks, known_ids) if i is not None]
        if canonical(lock, node_id) in known:
            return copy(snapshot_lock, snapshot_id)
        # The root and local flakes have no version of their own; merge their inputs
        if node.get("locked", {"type": "path"})["type"] != "path":
            return copy(lock, node_id)
        inputs = {
            name: target
            if isinstance(target, list)
            else merge(
                [child(source, i, name) for source, i in zip(known_locks, known_ids)],
                child(snapshot_lock, snapshot_id, name),
                target,
            )
            for name, target in node.get("inputs", {}).items()
        }
        return add({**node, "inputs": inputs}, node_id)

    root = merge([source["root"] for source in known_locks], snapshot_lock["root"], lock["root"])
    Path(FLAKE_LOCK).write_text(json.dumps({**lock, "nodes": nodes, "root": root}, indent=2, sort_keys=True) + "\n")


def cargo_lock_entries(raw):
    """The packages of a Cargo.lock, but not the version of czsls itself (a package without a
    source), which a release raises: that is no change of a dependency."""
    return sorted(
        json.dumps({k: v for k, v in package.items() if k != "version" or "source" in package}, sort_keys=True)
        for package in tomllib.loads(raw.decode()).get("package", [])
    )


def merge_cargo_lock(base, earlier, snapshot):
    """Cargo.lock is one entry: the snapshot's if master's is one from the base or an earlier
    snapshot. `cargo update --workspace` then writes master's version of czsls into it."""
    current = cargo_lock_entries(Path(CARGO_LOCK).read_bytes())
    if any(current == cargo_lock_entries(show(rev, CARGO_LOCK)) for rev in [base, *earlier]):
        Path(CARGO_LOCK).write_bytes(show(snapshot, CARGO_LOCK))


def main():
    snapshot = sys.argv[1]
    base = f"{snapshot}^"
    tags = subprocess.run(
        ["git", "tag", "--list", "deps-snapshot/*"], capture_output=True, text=True, check=True
    ).stdout.split()
    earlier = [tag for tag in tags if tag < snapshot]
    merge_flake_lock(base, earlier, snapshot)
    merge_cargo_lock(base, earlier, snapshot)


if __name__ == "__main__":
    main()
