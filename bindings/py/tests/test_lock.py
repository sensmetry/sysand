# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

"""`sysand.lock()` against the mock index."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from conftest import write_json_project
from mockindex import DEPENDENT, LIBRARY, MockIndex, usage

import sysand

DEP = "pkg:sysand/mock/dep"


def resolution(index: MockIndex) -> sysand.Resolution:
    return sysand.Resolution(default_index=[index.url], use_config=False)


def project_with(tmp_path: Path, usages: list[dict]) -> Path:
    """A json project with the given usages.

    Written by hand, as json: one of these tests asserts on a
    constraint-less usage, and `model.toml` has no index usage without a
    version constraint. `lock` itself works on either format,
    so what is lost here is only that these tests do not exercise the
    toml path -- see the note in `sysand/tests/cli_lock.rs`.
    """
    root = tmp_path / "proj"
    root.mkdir()
    write_json_project(root, "acme", "proj", "1.0.0")
    manifest = json.loads((root / ".project.json").read_text())
    manifest["usage"] = usages
    (root / ".project.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return root


def by_name(result: sysand.LockResult, name: str) -> sysand.LockedProject:
    [project] = [p for p in result["projects"] if p["name"] == name]
    return project


def test_lock_names_the_way_out_of_an_environment_a_newer_release_wrote(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    root = project_with(tmp_path, [])
    env_dir = root / sysand.env.DEFAULT_ENV_NAME
    env_dir.mkdir()
    (env_dir / "env.toml").write_text('version = "99.0"\n')

    with pytest.raises(sysand.ProjectError) as raised:
        sysand.lock(path=root, resolution=resolution(mock_index))

    message = str(raised.value)
    assert (
        "env metadata version `99.0` is newer than the latest this release reads"
        in message
    )
    assert "call `sync()`" in message


def test_lock_write_false_leaves_no_lockfile(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(DEP, "1.0.0", files={"dep.sysml": b"package Dep;"})
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])

    result = sysand.lock(path=root, resolution=resolution(mock_index), write=False)

    assert not (root / "sysand-lock.toml").exists()
    assert "lock_version = " in result["text"]
    assert {p["name"] for p in result["projects"]} == {"proj", "dep"}
    dep = by_name(result, "dep")
    assert dep["version"] == "1.0.0"
    assert dep["identifiers"] == [DEP]
    assert dep["publisher"] == "mock"
    assert any(
        mock_index.kpar_digest(DEP, "1.0.0").removeprefix("sha256:") in s
        for s in dep["sources"]
    )
    assert by_name(result, "proj")["usages"] == [DEP]


def test_lock_writes_exactly_text(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(DEP, "1.0.0")
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    res = resolution(mock_index)

    dry = sysand.lock(path=root, resolution=res, write=False)
    written = sysand.lock(path=root, resolution=res)

    lockfile = root / "sysand-lock.toml"
    assert lockfile.read_text() == written["text"] == dry["text"]
    # The lockfile is exactly what the CLI writes.
    assert lockfile.read_text() == sysand.lock(path=root, resolution=res)["text"]
    assert lockfile.read_text() == written["text"]


def test_lock_from_a_subdirectory_targets_the_project_root(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(DEP, "1.0.0")
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    nested = root / "src" / "deep"
    nested.mkdir(parents=True)

    sysand.lock(path=nested, resolution=resolution(mock_index))

    assert (root / "sysand-lock.toml").is_file()
    assert not (nested / "sysand-lock.toml").exists()


def test_lock_conflicts_name_the_dependent(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(LIBRARY, "0.10.3")
    mock_index.publish(LIBRARY, "0.11.0")
    mock_index.publish(DEPENDENT, "1.0.0", usage=[usage(LIBRARY, "0.10.1")])
    root = project_with(
        tmp_path,
        [usage(DEPENDENT, ">=1.0.0, <2.0.0"), usage(LIBRARY, ">=0.11.0, <0.12.0")],
    )

    with pytest.raises(sysand.SolveError) as excinfo:
        sysand.lock(path=root, resolution=resolution(mock_index))
    error = excinfo.value

    assert error.wrote is False
    assert error.kind == "no_solution"
    assert error.report and error.report in str(error)
    assert {
        "kind": "Constraint",
        "iri": LIBRARY,
        "constraint": "^0.10.1",
        "required_by": DEPENDENT,
    } in error.conflicts
    assert {
        "kind": "Constraint",
        "iri": LIBRARY,
        "constraint": ">=0.11.0, <0.12.0",
        "required_by": None,
    } in error.conflicts
    assert not (root / "sysand-lock.toml").exists()


def test_lock_no_matching_version(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(LIBRARY, "0.10.3")
    root = project_with(tmp_path, [usage(LIBRARY, ">=0.11.0, <0.12.0")])

    with pytest.raises(sysand.SolveError) as excinfo:
        sysand.lock(path=root, resolution=resolution(mock_index), write=False)
    error = excinfo.value

    # A constraint nothing satisfies rules out the project that stated it,
    # which is a solve failure, not a retrieval one: the project was fetched.
    assert error.kind == "no_solution"
    assert error.conflicts == [
        {
            "kind": "NoVersions",
            "iri": LIBRARY,
            "constraint": ">=0.11.0, <0.12.0",
            "defaulted": False,
            "found": ["0.10.3"],
            "required_by": None,
        }
    ]
    assert "requested version constraint" in str(error)


def test_lock_unknown_project_is_a_not_found_conflict(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    root = project_with(tmp_path, [usage("pkg:sysand/mock/absent")])

    with pytest.raises(sysand.SolveError) as excinfo:
        sysand.lock(path=root, resolution=resolution(mock_index), write=False)

    [conflict] = excinfo.value.conflicts
    assert conflict["kind"] == "NotFound"
    assert conflict["iri"] == "pkg:sysand/mock/absent"


def test_lock_not_in_project(tmp_path: Path, mock_index: MockIndex) -> None:
    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.lock(path=tmp_path, resolution=resolution(mock_index))
    assert excinfo.value.wrote is False
    assert "not inside a project" in str(excinfo.value)


@pytest.mark.parametrize("keyed_by_iri", [True, False])
def test_lock_provided_project_is_not_fetched(
    tmp_path: Path, mock_index: MockIndex, keyed_by_iri: bool
) -> None:
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    # Without `iri`, the project is provided under its own publisher and name
    provided: sysand.ProvidedProject = {
        "info": {
            "name": "dep",
            "publisher": "mock",
            "description": None,
            "version": "1.2.0",
            "license": None,
            "maintainer": [],
            "website": None,
            "topic": [],
            "usage": [],
        },
        "meta": {
            "index": {},
            "created": "2026-01-01T00:00:00Z",
            "metamodel": None,
            "includes_derived": None,
            "includes_implied": None,
            "checksum": None,
        },
    }
    if keyed_by_iri:
        provided["iri"] = DEP

    result = sysand.lock(
        path=root, resolution=resolution(mock_index), provided=[provided], write=False
    )

    dep = by_name(result, "dep")
    assert dep["version"] == "1.2.0"
    assert dep["sources"] == [], "a provided project has nothing to install"
    assert mock_index.requests("*/versions.json") == []


def test_lock_provided_project_needs_a_publisher_or_iri(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    provided: sysand.ProvidedProject = {
        "info": {
            "name": "dep",
            "publisher": None,
            "description": None,
            "version": "1.2.0",
            "license": None,
            "maintainer": [],
            "website": None,
            "topic": [],
            "usage": [],
        },
        "meta": {
            "index": {},
            "created": "2026-01-01T00:00:00Z",
            "metamodel": None,
            "includes_derived": None,
            "includes_implied": None,
            "checksum": None,
        },
    }

    with pytest.raises(ValueError, match="declares no publisher; give it an `iri`"):
        sysand.lock(
            path=root,
            resolution=resolution(mock_index),
            provided=[provided],
            write=False,
        )


def test_lock_auth(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(DEP, "1.0.0")
    mock_index.require_bearer("s3cret")
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    res = resolution(mock_index)

    with pytest.raises(sysand.AuthError) as excinfo:
        sysand.lock(path=root, resolution=res, write=False)
    assert excinfo.value.wrote is False

    result = sysand.lock(
        path=root,
        resolution=res,
        auth=sysand.AuthPolicy.bearer(url_glob=mock_index.url + "**", token="s3cret"),
        write=False,
    )
    assert by_name(result, "dep")["version"] == "1.0.0"


def test_lock_fails_on_a_broken_index_version(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(DEP, "1.0.0")
    # Its usage is not a valid `pkg:sysand` PURL, so the version is broken
    mock_index.publish(DEP, "1.1.0", usage=[usage("pkg:sysand/Acme/Lib")])
    root = project_with(
        tmp_path, [{"publisher": "mock", "name": "dep", "versionConstraint": "^1"}]
    )

    with pytest.raises(sysand.SolveError) as excinfo:
        sysand.lock(path=root, resolution=resolution(mock_index), write=False)
    message = str(excinfo.value)
    assert "version 1.1.0 advertises an invalid usage" in message
    assert "malformed `pkg:sysand` IRI `pkg:sysand/Acme/Lib`" in message
    assert "can be normalized to `pkg:sysand/acme/lib`" in message

    # A constraint that rules the version out does not skip it
    (tmp_path / "narrow").mkdir()
    root = project_with(
        tmp_path / "narrow",
        [{"publisher": "mock", "name": "dep", "versionConstraint": "~1.0"}],
    )
    with pytest.raises(sysand.SolveError) as excinfo:
        sysand.lock(path=root, resolution=resolution(mock_index), write=False)
    assert "version 1.1.0 advertises an invalid usage" in str(excinfo.value)


def test_lock_index_usage_spelled_unlike_the_project(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(DEP, "1.0.0")
    root = project_with(
        tmp_path, [{"publisher": "Mock", "name": "dep", "versionConstraint": "^1"}]
    )

    with pytest.raises(
        sysand.SysandError,
        match="resolved to version .* of `mock/dep`, but is rejected because its spelling",
    ):
        sysand.lock(path=root, resolution=resolution(mock_index), write=False)


def test_lock_reads_the_named_config_file(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(DEP, "1.0.0")
    root = project_with(tmp_path, [usage(DEP, ">=1.0.0")])
    config = tmp_path / "named.toml"
    config.write_text(f'[[index]]\nurl = "{mock_index.url}"\ndefault = true\n')

    # The named file is read even without `use_config`, as with the CLI's
    # `--no-config --config-file`.
    res = sysand.Resolution(config_file=config, use_config=False)
    result = sysand.lock(path=root, resolution=res, write=False)

    assert by_name(result, "dep")["version"] == "1.0.0"
    assert f"config_file={str(config)!r}" in repr(res)


def test_lock_rejects_an_invalid_named_config_file(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    root = project_with(tmp_path, [])
    config = tmp_path / "named.toml"
    config.write_text("[[index]\n")

    with pytest.raises(sysand.ProjectError, match="named.toml"):
        sysand.lock(
            path=root,
            resolution=sysand.Resolution(config_file=config, use_config=False),
            write=False,
        )


@pytest.mark.parametrize("name", ["missing.toml", "."])
def test_lock_rejects_a_named_config_file_it_cannot_read(
    tmp_path: Path, mock_index: MockIndex, name: str
) -> None:
    root = project_with(tmp_path, [])
    # Missing, or a directory.
    config = tmp_path / name

    with pytest.raises(sysand.ProjectError, match="failed to read file"):
        sysand.lock(
            path=root,
            resolution=sysand.Resolution(config_file=config, use_config=False),
            write=False,
        )
