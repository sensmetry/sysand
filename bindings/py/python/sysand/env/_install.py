# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2025 Sysand contributors <opensource@sensmetry.com>

from __future__ import annotations

import typing
from pathlib import Path

from .. import _sysand_core as sysand_rs


@typing.overload
def install_path(*, env_path: str | Path, iri: str, location: str | Path) -> None: ...


@typing.overload
def install_path(
    *, env_path: str | Path, publisher: str, name: str, location: str | Path
) -> None: ...


def install_path(
    *,
    env_path: str | Path,
    iri: str | None = None,
    publisher: str | None = None,
    name: str | None = None,
    location: str | Path,
) -> None:
    """Install a local project into an environment.

    The project is installed under one of two identifiers, and exactly one
    of them must be given:

    ``publisher`` and ``name``
        The identifier ``sysand sync`` installs a usage of that publisher
        and name under, so the installed project satisfies such usages.
        They must normalize as the project's own publisher and name do.

    ``iri``
        That IRI. A ``pkg:sysand`` IRI must be the one the project's own
        publisher and name give.

    Args:
        env_path: The environment directory.
        iri: The IRI to install the project under.
        publisher: The publisher to install the project under, given
            together with ``name``.
        name: The name to install the project under, given together with
            ``publisher``.
        location: The project to copy: a KPAR file or a project directory.

    Raises:
        TypeError: neither form was given, both were, or only one of
            ``publisher`` and ``name`` was.
        ValueError: ``iri`` is not an IRI, ``publisher`` or ``name`` is not
            valid, or the identifier names a project of another publisher or
            name than the one at ``location``.
        ProjectError: there is no readable, complete project at
            ``location``.
        EnvError: the environment is missing, unreadable or malformed, the
            project cannot be written into it, or the environment already
            has this version as an editable or workspace project.
    """
    sysand_rs.do_env_install_path_py(str(env_path), iri, publisher, name, str(location))


__all__ = ["install_path"]
