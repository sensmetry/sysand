# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

import json
import logging
import os
import re
import tempfile
from collections.abc import Callable
from pathlib import Path

import pytest
from conftest import write_json_project
from mockindex import MockIndex, run_cli_in
from pytest_httpserver import HTTPServer

import sysand

# `info` defaults to the CLI's resolution, which reaches the public index.
NO_INDEX = sysand.Resolution(use_index=False, use_config=False)


def _install_in_env(
    root: str | Path, publisher: str, name: str, version: str = "1.0.0"
) -> None:
    """Install version ``version`` of the project ``publisher``/``name`` into
    the environment of the project at ``root``, creating it if missing, so
    that ``add(lock=False)`` can check the spelling of an index usage."""
    env_path = Path(root) / sysand.env.DEFAULT_ENV_NAME
    if not env_path.is_dir():
        sysand.env.env(path=env_path)
    with tempfile.TemporaryDirectory() as source:
        # A json pair, written by hand: `init` writes a `model.toml`
        write_json_project(Path(source), publisher, name, version)
        normalized = [part.lower().replace(" ", "-") for part in (publisher, name)]
        sysand.env.install_path(
            env_path=env_path,
            iri="pkg:sysand/" + "/".join(normalized),
            location=source,
        )


# `sysand.init` takes a metamodel: a project declares one and it
# cannot be guessed.
SYSML = "https://www.omg.org/spec/SysML/20250201"


def test_basic_init(caplog: pytest.LogCaptureFixture) -> None:
    level = logging.DEBUG
    logging.basicConfig(level=level)
    caplog.set_level(level)

    with tempfile.TemporaryDirectory() as tmpdirname:
        sysand.init(
            project_dir=tmpdirname,
            name="test-basic-init",
            publisher="acme",
            version="1.2.3",
            metamodel=SYSML,
            kind=sysand.ProjectKind.MODEL_TOML,
        )

        assert caplog.record_tuples == [
            (
                "sysand_core.commands.init",
                logging.INFO,
                "    Creating interchange project `test-basic-init`",
            )
        ]
        # `init` writes a `model.toml`, through the binding as through
        # the CLI. The two json documents are what a build produces and
        # what a json project has.
        with open(Path(tmpdirname) / "model.toml", "r") as f:
            assert f.read() == (
                'manifest-version = "1.0"\n'
                "\n"
                "[project]\n"
                'publisher = "acme"\n'
                'name = "test-basic-init"\n'
                'version = "1.2.3"\n'
                "sources = []\n"
                f'metamodel = "{SYSML}"\n'
            )
        assert not (Path(tmpdirname) / ".project.json").exists()


def test_init_license(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="test-init-license",
        publisher="acme",
        version="1.2.3",
        license="MIT OR Apache-2.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    manifest = (tmp_path / "model.toml").read_text()
    assert 'license = "MIT OR Apache-2.0"' in manifest


def test_init_invalid_license(tmp_path: Path) -> None:
    with pytest.raises(ValueError):
        sysand.init(
            project_dir=tmp_path,
            name="test-init-invalid-license",
            publisher="acme",
            version="1.2.3",
            license="not a license",
            metamodel=SYSML,
            kind=sysand.ProjectKind.MODEL_TOML,
        )

    assert not (tmp_path / "model.toml").exists()


def test_init_metamodel(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="test-init-metamodel",
        publisher="acme",
        version="1.2.3",
        metamodel="https://www.omg.org/spec/KerML/20250201",
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    manifest = (tmp_path / "model.toml").read_text()
    assert 'metamodel = "https://www.omg.org/spec/KerML/20250201"' in manifest


def test_init_invalid_metamodel(tmp_path: Path) -> None:
    with pytest.raises(ValueError, match="is not a metamodel Sysand recognizes"):
        sysand.init(
            project_dir=tmp_path,
            name="test-init-invalid-metamodel",
            publisher="acme",
            version="1.2.3",
            metamodel="not an iri",
            kind=sysand.ProjectKind.MODEL_TOML,
        )

    assert not (tmp_path / ".project.json").exists()


def test_init_creates_missing_directories(tmp_path: Path) -> None:
    project_dir = tmp_path / "new" / "project"
    sysand.init(
        project_dir=project_dir,
        name="test-init-creates",
        publisher="acme",
        version="1.2.3",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    assert (project_dir / "model.toml").is_file()


def test_init_refused_creates_no_directory(tmp_path: Path) -> None:
    with pytest.raises(ValueError):
        sysand.init(
            project_dir=tmp_path / "new" / "project",
            name="x",
            publisher="acme",
            version="1.2.3",
            metamodel=SYSML,
            kind=sysand.ProjectKind.MODEL_TOML,
        )

    assert not (tmp_path / "new").exists()


def test_init_project_json(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="test-init-project-json",
        publisher="acme",
        version="1.2.3",
        metamodel="https://www.omg.org/spec/KerML/20250201",
        kind=sysand.ProjectKind.PROJECT_JSON,
        license="MIT",
    )

    info = json.loads((tmp_path / ".project.json").read_text())
    assert info == {
        "name": "test-init-project-json",
        "publisher": "acme",
        "version": "1.2.3",
        "license": "MIT",
    }
    meta = json.loads((tmp_path / ".meta.json").read_text())
    assert meta["metamodel"] == "https://www.omg.org/spec/KerML/20250201"
    assert not (tmp_path / "model.toml").exists()


def test_init_project_json_refuses_a_syside_metamodel(tmp_path: Path) -> None:
    with pytest.raises(ValueError, match="cannot use the Syside metamodel"):
        sysand.init(
            project_dir=tmp_path,
            name="test-init-syside-json",
            publisher="acme",
            version="1.2.3",
            metamodel="https://www.sysand.com/spec/SysML/20250201",
            kind=sysand.ProjectKind.PROJECT_JSON,
        )

    assert not (tmp_path / ".project.json").exists()


@pytest.mark.parametrize("kind", ["model-toml", "project-json", "kpar"])
def test_init_takes_only_a_project_kind(tmp_path: Path, kind: str) -> None:
    message = f"`kind` is {kind!r}, not a `ProjectKind`"
    with pytest.raises(TypeError, match=re.escape(message)):
        sysand.init(
            project_dir=tmp_path / "model",
            name="test-init-kind",
            publisher="acme",
            version="1.2.3",
            metamodel=SYSML,
            kind=kind,  # type: ignore[arg-type]
        )

    assert not (tmp_path / "model").exists()


def test_basic_env() -> None:
    with tempfile.TemporaryDirectory() as tmpdirname:
        env_path = Path(tmpdirname) / sysand.env.DEFAULT_ENV_NAME
        sysand.env.env(path=env_path)
        assert env_path.is_dir()
        content = (env_path / "env.toml").read_text()
        assert (
            content
            == '# This file is automatically generated by Sysand and is not intended to be edited manually.\n\nversion = "0.2"\n'
        )


def test_add_by_publisher_and_name() -> None:
    with tempfile.TemporaryDirectory() as tmpdirname:
        write_json_project(
            Path(tmpdirname), "acme", "test-add-by-publisher-and-name", "1.2.3"
        )

        _install_in_env(tmpdirname, "Acme Labs", "My.Project")
        _install_in_env(tmpdirname, "Acme Labs", "My.Project2")

        # Normalized takes the project's own spelling
        sysand.add(
            project_dir=tmpdirname,
            publisher="acme-labs",
            name="my.project",
            version_constraint="*",
            lock=False,
        )

        # The project's own spelling is checked
        sysand.add(
            project_dir=tmpdirname,
            publisher="Acme Labs",
            name="My.Project2",
            version_constraint="*",
            lock=False,
        )

        assert (
            (Path(tmpdirname) / ".project.json").read_text()
            == '{\n  "name": "test-add-by-publisher-and-name",\n  "publisher": "acme",\n  "version": "1.2.3",\n  "usage": [\n    {\n      "publisher": "Acme Labs",\n      "name": "My.Project",\n      "versionConstraint": "*"\n    },\n    {\n      "publisher": "Acme Labs",\n      "name": "My.Project2",\n      "versionConstraint": "*"\n    }\n  ]\n}\n'
        )


def test_remove_by_publisher_and_name() -> None:
    with tempfile.TemporaryDirectory() as tmpdirname:
        write_json_project(
            Path(tmpdirname), "acme", "test-remove-by-publisher-and-name", "1.2.3"
        )
        _install_in_env(tmpdirname, "acme-labs", "my.project")

        sysand.add(
            project_dir=tmpdirname,
            publisher="acme-labs",
            name="my.project",
            version_constraint="*",
            lock=False,
        )
        sysand.remove(project_dir=tmpdirname, publisher="acme-labs", name="my.project")

        assert (
            (Path(tmpdirname) / ".project.json").read_text()
            == '{\n  "name": "test-remove-by-publisher-and-name",\n  "publisher": "acme",\n  "version": "1.2.3"\n}\n'
        )


def test_the_shorthand_is_not_an_iri(tmp_path: Path) -> None:
    # `publisher/name` is refused as the relative reference it is, rather
    # than silently written, or reported "not found".
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    with pytest.raises(sysand.ProjectError):
        sysand.add(
            project_dir=tmp_path, iri="acme-labs/my.project", version_constraint="*"
        )
    with pytest.raises(sysand.ProjectError):
        sysand.remove(project_dir=tmp_path, iri="mock/library")
    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            iri="mock/library",
            version_constraint="1.0.0",
            must_exist=False,
        )
    assert "not declared" not in str(excinfo.value)

    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST


SYSAND_FORMATTED_MANIFEST = """{
  "version": "1.2.3",
  "name": "fidelity",
  "x-unknown-top-level": {
    "kept": true
  },
  "publisher": "acme",
  "usage": [
    {
      "dir": "../local-lib",
      "publisher": "local-pub",
      "name": "local-lib"
    },
    {
      "x-unknown-in-usage": null,
      "resource": "pkg:sysand/mock/library",
      "versionConstraint": ">=0.10.0, <0.11.0"
    }
  ]
}
"""


def _write_meta(directory: Path) -> None:
    """The `.meta.json` a json project needs beside its `.project.json`."""
    (directory / ".meta.json").write_text(
        '{"index": {}, "created": "1970-01-01T00:00:00Z"}\n'
    )


def _one_line_diff(before: str, after: str) -> tuple[str, str]:
    old_lines = before.splitlines(keepends=True)
    new_lines = after.splitlines(keepends=True)
    assert len(old_lines) == len(new_lines)
    differing = [(o, n) for o, n in zip(old_lines, new_lines) if o != n]
    assert len(differing) == 1, differing
    return differing[0]


def test_set_usage_constraint_preserves_document(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    change = sysand.set_usage_constraint(
        project_dir=tmp_path,
        iri="pkg:sysand/mock/library",
        version_constraint=">=0.11.0, <0.12.0",
    )

    assert change == {
        "found": True,
        "changed": True,
        "old_version_constraint": ">=0.10.0, <0.11.0",
        "new_version_constraint": ">=0.11.0, <0.12.0",
    }
    old_line, new_line = _one_line_diff(SYSAND_FORMATTED_MANIFEST, manifest.read_text())
    assert old_line == '      "versionConstraint": ">=0.10.0, <0.11.0"\n'
    assert new_line == '      "versionConstraint": ">=0.11.0, <0.12.0"\n'


def test_set_usage_constraint_by_iri(
    tmp_path: Path,
) -> None:
    (tmp_path / ".project.json").write_text(SYSAND_FORMATTED_MANIFEST)
    _write_meta(tmp_path)
    change = sysand.set_usage_constraint(
        project_dir=tmp_path, iri="pkg:sysand/mock/library", version_constraint="0.11.0"
    )
    assert change["found"] and change["changed"]
    # Written in its normalized form
    assert change["new_version_constraint"] == "^0.11.0"


def test_set_usage_constraint_cannot_clear(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    with pytest.raises(TypeError):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="mock",
            name="library",
            version_constraint=None,  # type: ignore[call-overload]
        )
    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST


def test_set_usage_constraint_appends_a_missing_constraint(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(
        SYSAND_FORMATTED_MANIFEST.replace(
            ',\n      "versionConstraint": ">=0.10.0, <0.11.0"', ""
        )
    )

    # Setting a constraint on a usage without one appends it as the last key.
    change = sysand.set_usage_constraint(
        project_dir=tmp_path,
        iri="pkg:sysand/mock/library",
        version_constraint="^0.11",
    )
    assert change["old_version_constraint"] is None
    assert change["new_version_constraint"] == "^0.11"
    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST.replace(
        ">=0.10.0, <0.11.0", "^0.11"
    )


def test_set_usage_constraint_unchanged_does_not_touch_file(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)
    os.utime(manifest, ns=(1_000_000_000_000_000_000, 1_000_000_000_000_000_000))
    before = manifest.stat()

    change = sysand.set_usage_constraint(
        project_dir=tmp_path,
        iri="pkg:sysand/mock/library",
        version_constraint=">=0.10.0, <0.11.0",
    )

    assert change["found"] is True
    assert change["changed"] is False
    assert (
        change["old_version_constraint"]
        == change["new_version_constraint"]
        == ">=0.10.0, <0.11.0"
    )
    after = manifest.stat()
    assert after.st_mtime_ns == before.st_mtime_ns
    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST


def test_set_usage_constraint_not_found(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="acme",
            name="absent",
            version_constraint="1.0.0",
        )
    assert excinfo.value.wrote is False
    assert isinstance(excinfo.value, RuntimeError)
    assert "usage `acme/absent` is not declared in" in str(excinfo.value)
    assert str(excinfo.value).endswith(".project.json`")

    change = sysand.set_usage_constraint(
        project_dir=tmp_path,
        publisher="acme",
        name="absent",
        version_constraint="1.0.0",
        must_exist=False,
    )
    assert change == {
        "found": False,
        "changed": False,
        "old_version_constraint": None,
        "new_version_constraint": None,
    }
    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST

    # A missing manifest is an error even with must_exist=False.
    with pytest.raises(sysand.ProjectError):
        sysand.set_usage_constraint(
            project_dir=tmp_path / "nowhere",
            publisher="acme",
            name="absent",
            version_constraint="1.0.0",
            must_exist=False,
        )


def test_set_usage_constraint_rejects_bad_input(tmp_path: Path) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    # The same faults `add` and `remove` reject, rejected the same way.
    with pytest.raises(sysand.ProjectError):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            iri="pkg:sysand/mock/library",
            version_constraint="nonsense",
        )
    with pytest.raises(sysand.ProjectError):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="ab",
            name="proj0",
            version_constraint="1.0.0",
        )
    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST

    manifest.write_text(
        SYSAND_FORMATTED_MANIFEST.replace(
            '"dir": "../local-lib"', '"resource": "pkg:sysand/mock/library"'
        )
    )
    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            iri="pkg:sysand/mock/library",
            version_constraint="1.0.0",
        )
    assert "usage `pkg:sysand/mock/library` is listed more than once" in str(
        excinfo.value
    )
    assert excinfo.value.wrote is False


def test_set_usage_constraint_normalizes_hand_formatted_whitespace(
    tmp_path: Path,
) -> None:
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(
        '{"name":"hand","version":"1.0.0","usage":[{"resource":"a:b","versionConstraint":"1.0.0"}],"z":1}'
    )
    sysand.set_usage_constraint(
        project_dir=tmp_path, iri="a:b", version_constraint="2.0.0"
    )
    # Same keys, same order, sysand's whitespace.
    assert (
        manifest.read_text()
        == """{
  "name": "hand",
  "version": "1.0.0",
  "usage": [
    {
      "resource": "a:b",
      "versionConstraint": "^2.0.0"
    }
  ],
  "z": 1
}
"""
    )


def test_add_returns_whether_a_usage_was_added(tmp_path: Path) -> None:
    write_json_project(Path(tmp_path), "acme", "test-add-returns", "1.2.3")
    _install_in_env(tmp_path, "acme-labs", "my.project")

    def add_mine() -> bool:
        return sysand.add(
            project_dir=tmp_path,
            publisher="acme-labs",
            name="my.project",
            version_constraint=">=1.0.0",
            lock=False,
        )

    assert add_mine() is True
    assert add_mine() is False
    assert (
        sysand.add(
            project_dir=tmp_path,
            iri="pkg:sysand/acme-labs/other",
            version_constraint="*",
            lock=False,
        )
        is True
    )


def test_set_usage_constraint_refuses_a_usage_that_cannot_hold_one(
    tmp_path: Path,
) -> None:
    # The directory usage in the fixture *is* the project `local-pub/local-lib`.
    # Reporting it as "not declared" would be false, and setting a constraint
    # on it is meaningless: a directory holds one version.
    manifest = tmp_path / ".project.json"
    _write_meta(tmp_path)
    manifest.write_text(SYSAND_FORMATTED_MANIFEST)

    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="local-pub",
            name="local-lib",
            version_constraint="1.0.0",
        )
    assert "directory usage" in str(excinfo.value)
    assert excinfo.value.wrote is False

    # `must_exist=False` means "absent is fine". This usage is not absent.
    with pytest.raises(sysand.ProjectError):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="local-pub",
            name="local-lib",
            version_constraint="1.0.0",
            must_exist=False,
        )

    assert manifest.read_text() == SYSAND_FORMATTED_MANIFEST


def test_remove_returns_the_removed_usages(tmp_path: Path) -> None:
    write_json_project(Path(tmp_path), "acme", "test-remove-returns", "1.2.3")
    _install_in_env(tmp_path, "acme-labs", "my.project")
    sysand.add(
        project_dir=tmp_path,
        publisher="acme-labs",
        name="my.project",
        version_constraint=">=1.0.0",
        lock=False,
    )

    removed = sysand.remove(
        project_dir=tmp_path, publisher="acme-labs", name="my.project"
    )

    assert removed == [
        {
            "publisher": "acme-labs",
            "name": "my.project",
            "version_constraint": ">=1.0.0",
        }
    ]


def test_usages_read_back_by_how_they_are_found(tmp_path: Path) -> None:
    write_json_project(Path(tmp_path), "acme", "proj", "1.0.0")
    _install_in_env(tmp_path, "acme-labs", "by.index")
    sysand.add(
        project_dir=tmp_path,
        publisher="acme-labs",
        name="by.index",
        version_constraint="*",
        lock=False,
    )
    # A `pkg:sysand` IRI is a resource usage, taken literally.
    sysand.add(
        project_dir=tmp_path,
        iri="pkg:sysand/acme-labs/by.iri",
        version_constraint="^1.0",
        lock=False,
    )
    sysand.add(
        project_dir=tmp_path,
        iri="https://example.com/by-url.kpar",
        version_constraint="*",
        lock=False,
    )

    info = sysand.info_path(project_dir=tmp_path)["kpar_info"]

    assert info["usage"] == [
        {"publisher": "acme-labs", "name": "by.index", "version_constraint": "*"},
        {"resource": "pkg:sysand/acme-labs/by.iri", "version_constraint": "^1.0"},
        {"resource": "https://example.com/by-url.kpar", "version_constraint": "*"},
    ]
    manifest = json.loads((tmp_path / ".project.json").read_text())
    assert manifest["usage"][0] == {
        "publisher": "acme-labs",
        "name": "by.index",
        "versionConstraint": "*",
    }


def _declare_dir_usage(root: Path) -> None:
    """Declare `acme-labs/my.project` in `../dep` in the project at `root`,
    by editing the manifest: the Python API cannot add a directory usage."""
    manifest_path = root / ".project.json"
    manifest = json.loads(manifest_path.read_text())
    manifest["usage"] = [
        {"dir": "../dep", "publisher": "acme-labs", "name": "my.project"}
    ]
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")


def test_remove_by_publisher_and_name_removes_a_directory_usage(
    tmp_path: Path,
) -> None:
    root = tmp_path / "proj"
    Path(root).mkdir(parents=True, exist_ok=True)
    write_json_project(Path(root), "acme", "proj", "1.0.0")
    _declare_dir_usage(root)

    removed = sysand.remove(project_dir=root, publisher="acme-labs", name="my.project")

    assert len(removed) == 1
    info = sysand.info_path(project_dir=root)["kpar_info"]
    assert info["usage"] == []


def test_remove_by_publisher_and_name_needs_no_index_usage_spelling(
    tmp_path: Path,
) -> None:
    # `ab` is too short for an index usage, but a directory usage may declare
    # it: `remove` names what is declared, as `sysand remove ab/my.project`
    root = tmp_path / "proj"
    Path(root).mkdir(parents=True, exist_ok=True)
    write_json_project(Path(root), "acme", "proj", "1.0.0")
    manifest_path = root / ".project.json"
    manifest = json.loads(manifest_path.read_text())
    manifest["usage"] = [{"dir": "../dep", "publisher": "ab", "name": "my.project"}]
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n")

    removed = sysand.remove(project_dir=root, publisher="ab", name="my.project")

    assert len(removed) == 1
    info = sysand.info_path(project_dir=root)["kpar_info"]
    assert info["usage"] == []


def test_remove_refuses_what_no_usage_can_declare(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="proj",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    for publisher, name, message in [
        ("acme/labs", "lib", "`acme/labs` is invalid: publisher cannot contain `/`"),
        ("acme", "", "`` is invalid: name cannot be empty"),
    ]:
        with pytest.raises(sysand.ProjectError) as excinfo:
            sysand.remove(project_dir=tmp_path, publisher=publisher, name=name)
        assert message in str(excinfo.value)


def test_remove_still_reports_an_absent_usage(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="proj",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.remove(project_dir=tmp_path, publisher="acme-labs", name="absent")
    assert "could not find usage" in str(excinfo.value)


def test_add_refuses_a_project_already_declared_as_another_kind(
    tmp_path: Path,
) -> None:
    root = tmp_path / "proj"
    Path(root).mkdir(parents=True, exist_ok=True)
    write_json_project(Path(root), "acme", "proj", "1.0.0")
    _declare_dir_usage(root)

    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.add(
            project_dir=root,
            publisher="acme-labs",
            name="my.project",
            version_constraint="*",
            lock=False,
        )
    message = str(excinfo.value)
    assert "already declared as a directory usage" in message
    assert "remove it before adding it as an index usage" in message

    info = sysand.info_path(project_dir=root)["kpar_info"]
    assert len(info["usage"]) == 1


def test_publisher_and_name_are_kept_as_spelled(tmp_path: Path) -> None:
    write_json_project(Path(tmp_path), "acme", "proj", "1.0.0")
    manifest = tmp_path / ".project.json"
    _install_in_env(tmp_path, "Acme Labs", "My.Project")

    sysand.add(
        project_dir=tmp_path,
        publisher="Acme Labs",
        name="My.Project",
        version_constraint="*",
        lock=False,
    )
    assert '"publisher": "Acme Labs"' in manifest.read_text()
    info = sysand.info_path(project_dir=tmp_path)["kpar_info"]
    assert info["usage"] == [
        {"publisher": "Acme Labs", "name": "My.Project", "version_constraint": "*"}
    ]

    change = sysand.set_usage_constraint(
        project_dir=tmp_path,
        publisher="Acme Labs",
        name="My.Project",
        version_constraint="^1",
    )
    assert change["found"] and change["changed"]

    # Another spelling of the same project is refused, and says so
    before = manifest.read_text()
    with pytest.raises(
        sysand.ProjectError,
        match="already declared as an index usage `Acme Labs/My.Project`",
    ):
        sysand.add(
            project_dir=tmp_path,
            publisher="ACME Labs",
            name="My.Project",
            version_constraint="^1",
            lock=False,
        )
    # But the normalized one takes the declared spelling, so this is the
    # same usage again
    assert (
        sysand.add(
            project_dir=tmp_path,
            publisher="acme-labs",
            name="my.project",
            version_constraint="^1",
            lock=False,
        )
        is False
    )
    with pytest.raises(
        sysand.ProjectError, match="did you mean `Acme Labs/My.Project`"
    ):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="acme-labs",
            name="my.project",
            version_constraint="^2",
            must_exist=False,
        )
    with pytest.raises(
        sysand.ProjectError, match="did you mean `Acme Labs/My.Project`"
    ):
        sysand.remove(project_dir=tmp_path, publisher="ACME Labs", name="My.Project")
    # Nor does its PURL
    with pytest.raises(sysand.ProjectError, match="name it by `publisher` and `name`"):
        sysand.remove(project_dir=tmp_path, iri="pkg:sysand/acme-labs/my.project")
    assert manifest.read_text() == before

    removed = sysand.remove(
        project_dir=tmp_path, publisher="Acme Labs", name="My.Project"
    )
    assert removed == [
        {"publisher": "Acme Labs", "name": "My.Project", "version_constraint": "^1"}
    ]


def test_a_legacy_purl_is_removed_by_publisher_and_name(tmp_path: Path) -> None:
    write_json_project(Path(tmp_path), "acme", "proj", "1.0.0")
    sysand.add(
        project_dir=tmp_path,
        iri="pkg:sysand/acme-labs/lib",
        version_constraint="^1",
        lock=False,
    )

    with pytest.raises(
        sysand.ProjectError, match="already declared as a resource usage"
    ):
        sysand.add(
            project_dir=tmp_path,
            publisher="acme-labs",
            name="lib",
            version_constraint="^1",
            lock=False,
        )
    with pytest.raises(sysand.ProjectError, match="not as an index usage"):
        sysand.set_usage_constraint(
            project_dir=tmp_path,
            publisher="acme-labs",
            name="lib",
            version_constraint="^2",
        )

    assert sysand.remove(project_dir=tmp_path, publisher="Acme Labs", name="Lib") == [
        {"resource": "pkg:sysand/acme-labs/lib", "version_constraint": "^1"}
    ]


def test_add_refuses_an_invalid_publisher_or_name(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="proj",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )
    manifest = (tmp_path / "model.toml").read_text()

    # With the messages `sysand add <publisher>/<name>` gives
    for publisher, name, message in [
        # publisher too short
        ("ab", "proj0", "index usage `ab/proj0` has an invalid publisher `ab`"),
        # would be a third PURL segment
        ("acme/labs", "proj", "`acme/labs` is invalid: publisher cannot contain `/`"),
        # two separators in a row
        ("acme", "my..project", "index usage `acme/my..project` has an invalid name"),
    ]:
        with pytest.raises(sysand.ProjectError, match=re.escape(message)):
            sysand.add(
                project_dir=tmp_path,
                publisher=publisher,
                name=name,
                version_constraint="*",
            )

    assert (tmp_path / "model.toml").read_text() == manifest


@pytest.mark.parametrize(
    "call",
    [
        pytest.param(
            lambda p, **kw: sysand.add(project_dir=p, version_constraint="*", **kw),
            id="add",
        ),
        pytest.param(lambda p, **kw: sysand.remove(project_dir=p, **kw), id="remove"),
        pytest.param(
            lambda p, **kw: sysand.set_usage_constraint(
                project_dir=p, version_constraint="1.0.0", **kw
            ),
            id="set_usage_constraint",
        ),
    ],
)
@pytest.mark.parametrize(
    "kwargs",
    [
        pytest.param({}, id="neither"),
        pytest.param(
            {"iri": "pkg:sysand/acme/lib", "publisher": "acme", "name": "lib"},
            id="both",
        ),
        pytest.param({"publisher": "acme"}, id="publisher-only"),
        pytest.param({"iri": "pkg:sysand/acme/lib", "name": "lib"}, id="iri-and-name"),
    ],
)
def test_the_dependency_is_named_exactly_once(
    tmp_path: Path,
    call: Callable[..., object],
    kwargs: dict[str, str],
) -> None:
    # Overloads make each of these a type error too; this pins the runtime
    # behaviour for callers who are not type-checked.
    write_json_project(Path(tmp_path), "acme", "proj", "1.0.0")
    before = (tmp_path / ".project.json").read_text()

    with pytest.raises(TypeError):
        call(tmp_path, **kwargs)

    assert (tmp_path / ".project.json").read_text() == before


def test_add_needs_a_version_constraint(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="proj",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )
    manifest = (tmp_path / "model.toml").read_text()

    for kwargs in [
        {"publisher": "acme", "name": "lib"},
        {"iri": "pkg:sysand/acme/lib"},
        {"iri": "https://example.com/lib.kpar"},
    ]:
        with pytest.raises(TypeError):
            sysand.add(project_dir=tmp_path, **kwargs)
        with pytest.raises(TypeError, match='"\\*"'):
            sysand.add(project_dir=tmp_path, version_constraint=None, **kwargs)  # type: ignore[call-overload]
    # Directory and KPAR usages are not reachable yet.
    with pytest.raises(TypeError):
        sysand.add(  # type: ignore[call-overload]
            project_dir=tmp_path,
            usage={"dir": "../dep", "publisher": "acme", "name": "dep"},
        )

    assert (tmp_path / "model.toml").read_text() == manifest


def _project_with_dir_usage(tmp_path: Path) -> tuple[Path, Path]:
    """A project using a sibling directory project, locked and synced offline
    by the shipped CLI, plus a `urn:kpar:dep` project installed by path."""
    root = tmp_path / "proj"
    dep = tmp_path / "dir-dep"
    kpar_dep = tmp_path / "kpar-dep"
    for name, path in [("proj", root), ("dir-dep", dep), ("kpar-dep", kpar_dep)]:
        path.mkdir()
        write_json_project(Path(path), "acme", name, "1.0.0")
        (path / f"{name}.sysml").write_text(f"package P_{name.replace('-', '_')};")
        sysand.include(project_dir=path, src_path=f"{name}.sysml")
    manifest = json.loads((root / ".project.json").read_text())
    manifest["usage"] = [{"dir": "../dir-dep", "publisher": "acme", "name": "dir-dep"}]
    (root / ".project.json").write_text(json.dumps(manifest, indent=2) + "\n")
    assert run_cli_in(root, "lock", "--no-config", "--no-index") == 0
    assert run_cli_in(root, "sync", "--no-config", "--no-index") == 0
    env_dir = root / sysand.env.DEFAULT_ENV_NAME
    # After `sync`, which prunes anything not in the lockfile.
    sysand.env.install_path(env_path=env_dir, iri="urn:kpar:dep", location=kpar_dep)
    return root, env_dir


def test_env_projects_lists_installed_and_editable(tmp_path: Path) -> None:
    root, env_dir = _project_with_dir_usage(tmp_path)

    projects = {p["name"]: p for p in sysand.env.projects(env_path=env_dir)}
    assert set(projects) == {"proj", "dir-dep", "kpar-dep"}
    for project in projects.values():
        assert set(project) == set(sysand.EnvProject.__annotations__)

    # The locked project itself is the environment's editable entry: `path`
    # is relative to the project root and it has no identifiers.
    own = projects["proj"]
    assert own["editable"] is True
    assert own["workspace"] is False
    assert own["publisher"] == "acme"
    assert own["version"] == "1.0.0"
    assert own["identifiers"] == []
    assert os.path.samefile(root / own["path"], root)
    assert own["usages"] == ["pkg:sysand/acme/dir-dep"]
    assert own["checksum"] is None

    # A directory usage is used in place: an editable entry, relative to
    # the project root, with no checksum.
    dir_dep = projects["dir-dep"]
    assert dir_dep["editable"] is True
    assert dir_dep["workspace"] is False
    assert dir_dep["identifiers"][0] == "pkg:sysand/acme/dir-dep"
    assert (root / dir_dep["path"] / "dir-dep.sysml").is_file()
    assert dir_dep["usages"] == []
    assert dir_dep["checksum"] is None

    kpar_dep = projects["kpar-dep"]
    assert kpar_dep["editable"] is False
    assert kpar_dep["identifiers"] == ["urn:kpar:dep"]
    assert (env_dir / kpar_dep["path"] / "kpar-dep.sysml").is_file()
    assert kpar_dep["path"].startswith("lib/")


def test_env_sources_is_exported(tmp_path: Path) -> None:
    _root, env_dir = _project_with_dir_usage(tmp_path)
    [kpar_dep] = [
        p for p in sysand.env.projects(env_path=env_dir) if p["name"] == "kpar-dep"
    ]

    [source] = sysand.env.sources(env_path=env_dir, iri="urn:kpar:dep")

    assert os.path.samefile(source, env_dir / kpar_dep["path"] / "kpar-dep.sysml")
    assert "sources" in sysand.env.__all__


def test_env_functions_take_publisher_and_name(tmp_path: Path) -> None:
    _root, env_dir = _project_with_dir_usage(tmp_path)
    [dir_dep] = [
        p for p in sysand.env.projects(env_path=env_dir) if p["name"] == "dir-dep"
    ]

    # The directory usage `acme`/`dir-dep` is installed under its PURL, so
    # any spelling that normalizes to it finds it.
    for publisher, name in [("acme", "dir-dep"), ("ACME", "Dir Dep")]:
        [source] = sysand.env.sources(env_path=env_dir, publisher=publisher, name=name)
        assert os.path.samefile(
            source, env_dir.parent / dir_dep["path"] / "dir-dep.sysml"
        )

    # The project at `kpar-dep` is `acme`/`kpar-dep`, installed as
    # `urn:kpar:dep`; its publisher and name find it as well.
    [source] = sysand.env.sources(env_path=env_dir, publisher="acme", name="kpar-dep")
    assert Path(source).name == "kpar-dep.sysml"

    for named in [
        {"publisher": "Acme Labs", "name": "Kpar Dep"},
        {"iri": "pkg:sysand/acme-labs/kpar-dep"},
    ]:
        with pytest.raises(ValueError, match="names a project of another publisher"):
            sysand.env.install_path(
                env_path=env_dir, location=tmp_path / "kpar-dep", **named
            )  # type: ignore[call-overload]
    sysand.env.install_path(
        env_path=env_dir,
        publisher="ACME",
        name="Kpar Dep",
        location=tmp_path / "kpar-dep",
    )
    [installed] = [
        p
        for p in sysand.env.projects(env_path=env_dir)
        if "pkg:sysand/acme/kpar-dep" in p["identifiers"]
    ]
    assert installed["name"] == "kpar-dep"
    [source] = sysand.env.sources(env_path=env_dir, iri="pkg:sysand/acme/kpar-dep")
    assert os.path.samefile(source, env_dir / installed["path"] / "kpar-dep.sysml")
    # Installed under two IRIs, `acme`/`kpar-dep` is two projects.
    with pytest.raises(ValueError, match="matches more than one installed project"):
        sysand.env.sources(env_path=env_dir, publisher="acme", name="kpar-dep")


def test_env_functions_take_one_form(tmp_path: Path) -> None:
    _root, env_dir = _project_with_dir_usage(tmp_path)
    before = sysand.env.projects(env_path=env_dir)

    for named in [
        {},
        {"publisher": "acme"},
        {"name": "dir-dep"},
        {"iri": "urn:kpar:dep", "publisher": "acme", "name": "dir-dep"},
    ]:
        with pytest.raises(TypeError, match="sources()"):
            sysand.env.sources(env_path=env_dir, **named)  # type: ignore[call-overload]
        with pytest.raises(TypeError, match="install_path()"):
            sysand.env.install_path(  # type: ignore[call-overload]
                env_path=env_dir, location=tmp_path / "kpar-dep", **named
            )
    with pytest.raises(ValueError, match="is invalid"):
        sysand.env.sources(env_path=env_dir, publisher="", name="dir-dep")
    with pytest.raises(ValueError, match="is invalid"):
        sysand.env.install_path(
            env_path=env_dir,
            publisher="acme",
            name="",
            location=tmp_path / "kpar-dep",
        )
    assert sysand.env.projects(env_path=env_dir) == before


def test_env_functions_reject_non_iri(tmp_path: Path) -> None:
    _root, env_dir = _project_with_dir_usage(tmp_path)
    before = sysand.env.projects(env_path=env_dir)

    # `publisher/name` is not an IRI: refused
    with pytest.raises(ValueError, match="invalid IRI `acme/kpar-dep`"):
        sysand.env.sources(env_path=env_dir, iri="acme/kpar-dep")
    with pytest.raises(ValueError, match="invalid IRI `acme/kpar-dep`"):
        sysand.env.install_path(
            env_path=env_dir, iri="acme/kpar-dep", location=tmp_path / "kpar-dep"
        )
    assert sysand.env.projects(env_path=env_dir) == before

    with pytest.raises(ValueError, match="invalid version constraint"):
        sysand.env.sources(env_path=env_dir, iri="urn:kpar:dep", version="nope")


def test_env_functions_error_types(tmp_path: Path) -> None:
    _, env_dir = _project_with_dir_usage(tmp_path)

    with pytest.raises(sysand.NotFoundError, match="urn:kpar:absent"):
        sysand.env.sources(env_path=env_dir, iri="urn:kpar:absent")
    with pytest.raises(sysand.NotFoundError, match=r"\(\^2"):
        sysand.env.sources(env_path=env_dir, iri="urn:kpar:dep", version="2")

    empty = tmp_path / "empty"
    empty.mkdir()
    with pytest.raises(sysand.ProjectError, match="lacks project information"):
        sysand.env.install_path(env_path=env_dir, iri="urn:kpar:x", location=empty)
    with pytest.raises(sysand.ProjectError):
        sysand.env.install_path(
            env_path=env_dir, iri="urn:kpar:x", location=tmp_path / "nope"
        )


def test_env_projects_missing_env(tmp_path: Path) -> None:
    with pytest.raises(sysand.EnvError) as excinfo:
        sysand.env.projects(env_path=tmp_path / "nope")
    assert excinfo.value.wrote is False
    assert isinstance(excinfo.value, RuntimeError)
    assert isinstance(excinfo.value, sysand.SysandError)

    # The same failure raises the same class from `install_path`.
    with pytest.raises(sysand.EnvError):
        sysand.env.install_path(
            env_path=tmp_path / "nope", iri="urn:kpar:x", location=tmp_path
        )


def test_discover(tmp_path: Path) -> None:
    assert sysand.discover(path=tmp_path) == {
        "project_root": None,
        "workspace_root": None,
    }

    root = tmp_path / "ws" / "proj"
    root.mkdir(parents=True)
    sysand.init(
        project_dir=root,
        name="discover",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )
    nested = root / "src" / "deep"
    nested.mkdir(parents=True)

    for start in (root, nested):
        found = sysand.discover(path=start)
        assert found["project_root"] is not None
        assert os.path.samefile(found["project_root"], root)
        assert found["workspace_root"] is None
    assert sysand.discover(path=root)["project_root"] == str(sysand.root(path=root))

    (tmp_path / "ws" / "model.toml").write_text(
        'manifest-version = "1.0"\n\n[workspace]\nmembers = ["proj"]\n'
    )
    found = sysand.discover(path=nested)
    assert found["workspace_root"] is not None
    assert os.path.samefile(found["workspace_root"], tmp_path / "ws")
    assert found["project_root"] is not None
    assert os.path.samefile(found["project_root"], root)
    # A workspace root defines no project.
    assert sysand.discover(path=tmp_path / "ws")["project_root"] is None

    (tmp_path / "ws" / "model.toml").write_text("not toml = = =")
    with pytest.raises(sysand.ProjectError) as excinfo:
        sysand.discover(path=root)
    assert excinfo.value.wrote is False


def test_discover_rejects_a_nested_workspace(tmp_path: Path) -> None:
    """Nested workspaces are not supported, and `discover` says so rather
    than picking one: every command rejects the tree, so reporting a
    location for it would be a lie."""
    inner = tmp_path / "outer" / "inner"
    proj = inner / "proj"
    proj.mkdir(parents=True)
    sysand.init(
        project_dir=proj,
        name="nested",
        publisher="acme",
        version="1.0.0",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )
    for at, members in ((tmp_path / "outer", "inner"), (inner, "proj")):
        (at / "model.toml").write_text(
            f'manifest-version = "1.0"\n\n[workspace]\nmembers = ["{members}"]\n'
        )

    with pytest.raises(sysand.ProjectError):
        sysand.discover(path=proj)


def test_discover_on_a_missing_path_is_an_error(tmp_path: Path) -> None:
    with pytest.raises(sysand.ProjectError):
        sysand.discover(path=tmp_path / "nope" / "deeper")


def test_basic_info(tmp_path: Path, caplog: pytest.LogCaptureFixture) -> None:
    level = logging.DEBUG
    logging.basicConfig(level=level)
    caplog.set_level(level)

    with tempfile.TemporaryDirectory() as tmpdirname:
        write_json_project(Path(tmpdirname), "acme", "test-basic-info", "1.2.3")

        manifest = sysand.info_path(project_dir=tmpdirname)
        assert set(manifest) == set(sysand.ProjectManifest.__annotations__)
        info = manifest["kpar_info"]
        meta = manifest["kpar_meta"]
        assert meta is not None

        assert info == {
            "name": "test-basic-info",
            "publisher": "acme",
            "description": None,
            "version": "1.2.3",
            "license": None,
            "maintainer": [],
            "website": None,
            "topic": [],
            "usage": [],
        }
        assert meta["index"] == {}

        file_uri = Path(tmpdirname).resolve().as_uri()

        resolved = sysand.info(path=tmp_path, iri=file_uri, resolution=NO_INDEX)
        assert resolved == manifest


def test_info_refuses_a_model_toml_project(tmp_path: Path) -> None:
    sysand.init(
        project_dir=tmp_path,
        name="test-info-toml",
        publisher="acme",
        version="1.2.3",
        metamodel=SYSML,
        kind=sysand.ProjectKind.MODEL_TOML,
    )

    with pytest.raises(NotImplementedError, match="is a `model.toml` project"):
        sysand.info_path(project_dir=tmp_path)
    with pytest.raises(NotImplementedError, match="is a `model.toml` project"):
        sysand.info(path=tmp_path, iri=tmp_path.resolve().as_uri(), resolution=NO_INDEX)


def test_http_info(
    tmp_path: Path, caplog: pytest.LogCaptureFixture, httpserver: HTTPServer
) -> None:
    level = logging.DEBUG
    logging.basicConfig(level=level)
    caplog.set_level(level)

    httpserver.expect_request("/.project.json").respond_with_json(
        {"name": "test_http_info", "publisher": "acme", "version": "1.2.3"}
    )
    httpserver.expect_request("/.meta.json").respond_with_json(
        {"index": {}, "created": "2000-01-01T00:00:00.123456789Z"}
    )

    manifest = sysand.info(
        path=tmp_path, iri=httpserver.url_for(""), resolution=NO_INDEX
    )
    info = manifest["kpar_info"]
    meta = manifest["kpar_meta"]

    assert info == {
        "name": "test_http_info",
        "publisher": "acme",
        "description": None,
        "version": "1.2.3",
        "license": None,
        "maintainer": [],
        "website": None,
        "topic": [],
        "usage": [],
    }

    assert meta["index"] == {}
    assert meta["metamodel"] is None
    assert meta["includes_derived"] is None
    assert meta["includes_implied"] is None
    assert meta["checksum"] is None


def test_index_info(
    tmp_path: Path, caplog: pytest.LogCaptureFixture, mock_index: MockIndex
) -> None:
    level = logging.DEBUG
    logging.basicConfig(level=level)
    caplog.set_level(level)

    # Non-PURL IRIs live under `/_iri/<sha256hex>/`; the fixture serves the
    # real index layout, with no discovery document (index_root defaults to
    # the discovery root).
    mock_index.publish("urn:kpar:test_index_info", "1.2.3")

    manifest = sysand.info(
        path=tmp_path,
        iri="urn:kpar:test_index_info",
        resolution=sysand.Resolution(default_index=[mock_index.url], use_config=False),
    )
    info = manifest["kpar_info"]
    meta = manifest["kpar_meta"]

    assert info["name"] == "test_index_info"
    assert info["version"] == "1.2.3"
    assert info["usage"] == []
    assert info["publisher"] is None

    assert meta["index"] == {}
    assert isinstance(meta["created"], str)
    assert re.match(r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}Z$", meta["created"])
    assert meta["metamodel"] is None
    assert meta["includes_derived"] is None
    assert meta["includes_implied"] is None
    assert meta["checksum"] is None

    iri_dir = "/_iri/19148b59a7f258e6eab15189ebcc5b6f884e02690a3b27f3f43e4c6e15dd9536"
    assert mock_index.requests("*/versions.json") == [f"{iri_dir}/versions.json"]
    assert mock_index.requests("/index.json") == []


def test_model_roundtrip() -> None:
    # Round-trips the typed dicts through the Rust model types
    from sysand._sysand_core import _do_model_roundtrip_py  # type: ignore

    info: sysand.InterchangeProjectInfo = {
        "name": "roundtrip-project",
        "publisher": "acme",
        "description": "A project with every exposed info field",
        "version": "1.2.3",
        "license": "MIT",
        "maintainer": ["Alice", "Bob"],
        "website": "https://example.com/roundtrip",
        "topic": ["sysml", "bindings"],
        "usage": [
            sysand.InterchangeProjectUsageResource(
                resource="https://example.com/remote-lib.kpar",
                version_constraint=">=1.0.0",
            ),
            sysand.InterchangeProjectUsageIndex(
                publisher="acme",
                name="index-lib",
                version_constraint="^2.0",
            ),
            sysand.InterchangeProjectUsageDirectory(
                dir="../local-lib", publisher="local-pub", name="local-lib"
            ),
            sysand.InterchangeProjectUsageKparPath(
                kpar_path="deps/archive-lib.kpar",
                publisher="archive-pub",
                name="archive-lib",
            ),
            sysand.InterchangeProjectUsageRemoteKpar(
                kpar_url="https://example.com/remote-archive.kpar",
                publisher="remote-pub",
                name="remote-archive",
            ),
            sysand.InterchangeProjectUsageRemoteKpar(
                kpar_url="https://www.omg.org/spec/KerML/20250201/Semantic-Library.kpar",
                publisher=None,
                name="Kernel Semantic Library",
            ),
        ],
    }

    metadata: sysand.InterchangeProjectMetadata = {
        "index": {"Alpha": "src/Alpha.sysml", "Beta": "src/nested/Beta.kerml"},
        "created": "2026-01-02T03:04:05Z",
        "metamodel": "https://www.omg.org/spec/SysML/20250201",
        "includes_derived": True,
        "includes_implied": False,
        # The OMG shape: no `root`, no `exports`. A dict read from Sysand
        # carries the keys as None.
        "root": None,
        "exports": None,
        "checksum": {
            "src/Alpha.sysml": sysand.InterchangeProjectChecksum(
                value="0123456789abcdef", algorithm="MD5"
            ),
            "src/nested/Beta.kerml": sysand.InterchangeProjectChecksum(
                value="deadbeef", algorithm="ADLER32"
            ),
        },
    }

    roundtripped_info, roundtripped_metadata = _do_model_roundtrip_py(info, metadata)

    assert roundtripped_info == info
    assert roundtripped_metadata == metadata


def _model_roundtrip(
    usage: list[sysand.InterchangeProjectUsage],
) -> list[sysand.InterchangeProjectUsage]:
    from sysand._sysand_core import _do_model_roundtrip_py  # type: ignore

    info: sysand.InterchangeProjectInfo = {
        "name": "proj",
        "publisher": "acme",
        "description": None,
        "version": "1.0.0",
        "license": None,
        "maintainer": [],
        "website": None,
        "topic": [],
        "usage": usage,
    }
    metadata: sysand.InterchangeProjectMetadata = {
        "index": {},
        "created": "2026-01-02T03:04:05Z",
        "metamodel": None,
        "includes_derived": None,
        "includes_implied": None,
        "checksum": None,
    }
    roundtripped_info, _ = _do_model_roundtrip_py(info, metadata)
    return roundtripped_info["usage"]  # type: ignore[no-any-return]


def test_usages_round_trip_as_given() -> None:
    usage: list[sysand.InterchangeProjectUsage] = [
        sysand.InterchangeProjectUsageResource(
            resource="pkg:sysand/acme/index-lib", version_constraint=None
        ),
        sysand.InterchangeProjectUsageIndex(
            publisher="Acme Labs", name="Other Lib", version_constraint="^1"
        ),
    ]

    assert _model_roundtrip(usage) == [
        {"resource": "pkg:sysand/acme/index-lib", "version_constraint": None},
        {"publisher": "Acme Labs", "name": "Other Lib", "version_constraint": "^1"},
    ]


def test_an_index_usage_needs_a_constraint() -> None:
    with pytest.raises(TypeError, match="usage"):
        _model_roundtrip(
            [{"publisher": "Acme Labs", "name": "Other Lib"}]  # type: ignore[list-item]
        )


def compare_sources(
    sources: list[Path] | list[str],
    expected_sources: list[Path] | list[str],
) -> None:
    assert len(sources) == len(expected_sources)
    for source, expected_source in zip(sources, expected_sources):
        assert os.path.samefile(source, expected_source), (
            f"source: {source}, expected_source: {expected_source}"
        )


def test_end_to_end_install_sources() -> None:
    # A standard library is identified by its hard-coded IRI; the version must
    # match the embedded standard library metadata.
    std_iri = "https://www.omg.org/spec/KerML/20250201/Function-Library.kpar"
    std_version = "1.0.0"

    with (
        tempfile.TemporaryDirectory() as tmp_main,
        tempfile.TemporaryDirectory() as tmp_dep,
        tempfile.TemporaryDirectory() as tmp_std,
    ):
        tmp_main = Path(tmp_main).resolve()
        tmp_dep = Path(tmp_dep).resolve()
        tmp_std = Path(tmp_std).resolve()
        write_json_project(
            Path(tmp_main), "acme", "test-end-to-end-install-sources", "1.2.3"
        )
        write_json_project(
            Path(tmp_dep), "acme", "test-end-to-end-install-sources-dep", "1.2.3"
        )
        write_json_project(
            Path(tmp_std), "acme", "Kernel Function Library", std_version
        )

        with open(Path(tmp_main) / "src.sysml", "w") as f:
            f.write("package Src;")

        sysand.include(project_dir=tmp_main, src_path="src.sysml")

        with open(Path(tmp_dep) / "src_dep.sysml", "w") as f:
            f.write("package SrcDep;")

        sysand.include(project_dir=tmp_dep, src_path="src_dep.sysml")

        with open(Path(tmp_std) / "src_std.sysml", "w") as f:
            f.write("package SrcStd;")

        sysand.include(project_dir=tmp_std, src_path="src_std.sysml")

        env_path = Path(tmp_main) / sysand.env.DEFAULT_ENV_NAME

        sysand.env.env(path=env_path)

        sysand.env.install_path(
            env_path=env_path,
            iri="urn:kpar:test-end-to-end-install-sources-dep",
            location=tmp_dep,
        )
        sysand.env.install_path(env_path=env_path, iri=std_iri, location=tmp_std)

        sysand.add(
            project_dir=tmp_main,
            iri="urn:kpar:test-end-to-end-install-sources-dep",
            version_constraint="1.2.3",
            lock=False,
        )
        sysand.add(
            project_dir=tmp_main,
            iri=std_iri,
            version_constraint=std_version,
            lock=False,
        )

        dep_src = (
            env_path
            / "lib"
            / "kpar.test-end-to-end-install-sources-dep_1.2.3"
            / "src_dep.sysml"
        )

        [std_src] = (env_path / "lib").glob("*/src_std.sysml")

        # By default, as in the CLI, the project's own sources are listed with
        # those of its dependencies other than std libs, from the project's
        # own environment.
        compare_sources(
            sysand.sources(project_dir=tmp_main),
            [str(Path(tmp_main) / "src.sysml"), str(dep_src)],
        )
        # A project with no environment and no dependencies lists its own.
        compare_sources(
            sysand.sources(project_dir=tmp_dep),
            [str(Path(tmp_dep) / "src_dep.sysml")],
        )
        # Only the project's own sources.
        compare_sources(
            sysand.sources(project_dir=tmp_main, dependencies=sysand.Dependencies.NONE),
            [str(Path(tmp_main) / "src.sysml")],
        )
        # Own sources together with dependency sources, excluding std libs.
        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                dependencies=sysand.Dependencies.DEPS,
                env_path=env_path,
            ),
            [str(Path(tmp_main) / "src.sysml"), str(dep_src)],
        )
        # Only dependency sources.
        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                include_own=False,
                dependencies=sysand.Dependencies.DEPS,
                env_path=env_path,
            ),
            [str(dep_src)],
        )
        # Neither own sources nor dependencies yields nothing.
        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                include_own=False,
                dependencies=sysand.Dependencies.NONE,
            ),
            [],
        )

        # DEPS_STD includes both the dependency and the std lib.
        compare_sources(
            sorted(
                sysand.sources(
                    project_dir=tmp_main,
                    include_own=False,
                    dependencies=sysand.Dependencies.DEPS_STD,
                    env_path=env_path,
                ),
                key=lambda p: Path(p).name,
            ),
            sorted([str(dep_src), str(std_src)], key=lambda p: Path(p).name),
        )
        # STD includes only the std lib.
        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                include_own=False,
                dependencies=sysand.Dependencies.STD,
                env_path=env_path,
            ),
            [str(std_src)],
        )

        sysand.exclude(project_dir=tmp_main, src_path="src.sysml")

        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                dependencies=sysand.Dependencies.DEPS,
                env_path=env_path,
            ),
            [str(dep_src)],
        )
        compare_sources(
            sysand.sources(
                project_dir=tmp_main,
                include_own=False,
                dependencies=sysand.Dependencies.DEPS,
                env_path=env_path,
            ),
            [str(dep_src)],
        )


def test_root() -> None:
    with tempfile.TemporaryDirectory() as tmpdirname:
        tmpdirname = Path(tmpdirname).resolve()
        sysand.init(
            project_dir=tmpdirname,
            name="test-root",
            publisher="acme",
            version="1.2.3",
            metamodel=SYSML,
            kind=sysand.ProjectKind.MODEL_TOML,
        )

        subdir = tmpdirname / "sub" / "nested"
        subdir.mkdir(parents=True)

        root_from_top = sysand.root(path=tmpdirname)
        root_from_sub = sysand.root(path=subdir)

        assert root_from_top is not None
        assert root_from_sub is not None
        assert os.path.samefile(root_from_top, tmpdirname)
        assert os.path.samefile(root_from_sub, tmpdirname)


def test_root_not_in_project() -> None:
    with tempfile.TemporaryDirectory() as tmpdirname:
        assert sysand.root(path=tmpdirname) is None


@pytest.mark.parametrize(
    "compression",
    [None, sysand.CompressionMethod.STORED, sysand.CompressionMethod.DEFLATED],
)
def test_build(compression: sysand.CompressionMethod | None) -> None:
    with tempfile.TemporaryDirectory() as tmp_main:
        tmp_main = Path(tmp_main).resolve()
        write_json_project(Path(tmp_main), "acme", "test-build", "1.2.3")

        with open(tmp_main / "src.sysml", "w") as f:
            f.write("package Src;")

        sysand.include(project_dir=tmp_main, src_path="src.sysml")

        sysand.build(
            output_path=tmp_main / "test-build.kpar",
            project_dir=tmp_main,
            compression=compression,
        )


def test_syside_metadata_shapes(tmp_path: Path) -> None:
    """A Syside-metamodel ``.meta.json`` carries ``root`` and
    ``exports`` and no ``index``. Its format is not final, so reading one
    from disk is refused; the dict a caller passes in may leave the three
    keys out."""
    from sysand._sysand_core import _do_model_roundtrip_py  # type: ignore

    syside = "https://www.sysand.com/spec/SysML/20250201"
    with tempfile.TemporaryDirectory() as tmpdirname:
        root = Path(tmpdirname)
        (root / ".project.json").write_text(
            json.dumps(
                {
                    "name": "widgets",
                    "publisher": "acme",
                    "version": "1.0.0",
                    "usage": [],
                }
            )
        )
        (root / ".meta.json").write_text(
            json.dumps(
                {
                    "root": "main.sysml",
                    "exports": ["Widgets"],
                    "created": "2026-01-01T00:00:00Z",
                    "metamodel": syside,
                    "checksum": {
                        "main.sysml": {"value": "0" * 64, "algorithm": "SHA256"}
                    },
                }
            )
        )
        (root / "main.sysml").write_text("package Widgets;\n")

        with pytest.raises(sysand.ResolutionError, match="not accepted yet"):
            sysand.info(path=tmp_path, iri=root.resolve().as_uri())

    # A dict without the three keys is accepted, and comes back with them.
    info: sysand.InterchangeProjectInfo = {
        "name": "widgets",
        "publisher": "acme",
        "description": None,
        "version": "1.0.0",
        "license": None,
        "maintainer": [],
        "website": None,
        "topic": [],
        "usage": [],
    }
    metadata = {
        "created": "2026-01-02T03:04:05Z",
        "metamodel": None,
        "includes_derived": None,
        "includes_implied": None,
        "checksum": None,
    }
    _, roundtripped = _do_model_roundtrip_py(info, metadata)
    assert roundtripped["index"] is None
    assert roundtripped["root"] is None
    assert roundtripped["exports"] is None

    # And the Syside shape round-trips.
    metadata = {
        "root": "main.sysml",
        "exports": ["Widgets", "Parts"],
        "created": "2026-01-02T03:04:05Z",
        "metamodel": syside,
        "includes_derived": None,
        "includes_implied": None,
        "checksum": None,
    }
    _, roundtripped = _do_model_roundtrip_py(info, metadata)
    assert roundtripped["index"] is None
    assert roundtripped["root"] == "main.sysml"
    assert roundtripped["exports"] == ["Widgets", "Parts"]


def test_set_usage_constraint_on_a_toml_project() -> None:
    """The verb has a `model.toml` arm. One line changes; a missing usage
    is reported or refused as on a json project, naming `model.toml`; a
    usage that is not an index usage has no constraint to set."""
    with tempfile.TemporaryDirectory() as tmpdirname:
        root = Path(tmpdirname)
        manifest = root / "model.toml"
        manifest.write_text(
            'manifest-version = "1.0"\n\n[project]\npublisher = "acme"\nname = "app"\n'
            'version = "1.0.0"\nsources = []\n'
            'metamodel = "https://www.omg.org/spec/SysML/20250201"\n\n'
            '[[inline-usages]]\npublisher = "acme"\nname = "lib"\nversion = "^1"\n\n'
            '[[inline-usages]]\npublisher = "acme"\nname = "local"\ndir = "../local"\n'
        )
        before = manifest.read_text().splitlines()

        change = sysand.set_usage_constraint(
            project_dir=root, publisher="acme", name="lib", version_constraint="^2"
        )
        assert change["found"] is True
        assert change["changed"] is True
        assert change["old_version_constraint"] == "^1"
        assert change["new_version_constraint"] == "^2"
        after = manifest.read_text().splitlines()
        assert len(before) == len(after)
        assert sum(1 for b, a in zip(before, after) if b != a) == 1
        assert 'version = "^2"' in after

        # The PURL names the same entry.
        change = sysand.set_usage_constraint(
            project_dir=root, iri="pkg:sysand/acme/lib", version_constraint="^2"
        )
        assert change["found"] is True
        assert change["changed"] is False

        change = sysand.set_usage_constraint(
            project_dir=root,
            publisher="acme",
            name="missing",
            version_constraint="^1",
            must_exist=False,
        )
        assert change["found"] is False
        with pytest.raises(sysand.ProjectError) as excinfo:
            sysand.set_usage_constraint(
                project_dir=root,
                publisher="acme",
                name="missing",
                version_constraint="^1",
            )
        assert "model.toml" in str(excinfo.value)

        with pytest.raises(sysand.ProjectError) as excinfo:
            sysand.set_usage_constraint(
                project_dir=root,
                publisher="acme",
                name="local",
                version_constraint="^1",
            )
        assert "not an index usage" in str(excinfo.value)
        # A `model.toml` usage is addressed by identity, not by an IRI.
        with pytest.raises(sysand.ProjectError) as excinfo:
            sysand.set_usage_constraint(
                project_dir=root, iri="urn:kpar:lib", version_constraint="^1"
            )
        assert "pkg:sysand" in str(excinfo.value)
