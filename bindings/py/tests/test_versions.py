# SPDX-License-Identifier: MIT OR Apache-2.0
# SPDX-FileCopyrightText: © 2026 Sysand contributors <opensource@sensmetry.com>

"""`sysand.versions()` against the mock index.

Every call here passes an explicit `resolution=`: the default `Resolution()`
means the CLI's configuration files plus the public default index, which no
test may touch."""

from __future__ import annotations

import json
from pathlib import Path

import pytest
from mockindex import LIBRARY, MockIndex

import sysand

IRI = "urn:kpar:versions_probe"


def resolution(index: MockIndex) -> sysand.Resolution:
    return sysand.Resolution(default_index=[index.url], use_config=False)


def test_versions_lists_highest_first_with_one_request(
    tmp_path: Path, mock_index: MockIndex
) -> None:
    mock_index.publish(IRI, "0.10.3")
    mock_index.publish(IRI, "1.0.0")
    mock_index.publish(IRI, "0.11.0")

    listing = sysand.versions(path=tmp_path, iri=IRI, resolution=resolution(mock_index))

    assert listing == {
        "iri": IRI,
        "versions": ["1.0.0", "0.11.0", "0.10.3"],
        "ignored": [],
    }
    assert mock_index.requests("*/versions.json") == [MockIndex.versions_path(IRI)]
    # The listing is answered from `versions.json` alone.
    assert mock_index.requests("*/.project.json") == []
    assert mock_index.requests("*/.meta.json") == []
    assert mock_index.requests("*/project.kpar") == []


def test_versions_of_a_purl(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(LIBRARY, "0.10.3")

    listing = sysand.versions(
        path=tmp_path, iri=LIBRARY, resolution=resolution(mock_index)
    )

    assert listing["iri"] == LIBRARY
    assert listing["versions"] == ["0.10.3"]


def test_versions_by_publisher_and_name(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(LIBRARY, "0.10.3")
    mock_index.publish(LIBRARY, "0.11.0")

    listing = sysand.versions(
        path=tmp_path,
        publisher="mock",
        name="library",
        resolution=resolution(mock_index),
    )

    assert listing == {
        "iri": LIBRARY,
        "versions": ["0.11.0", "0.10.3"],
        "ignored": [],
    }


def test_versions_takes_one_form(tmp_path: Path, mock_index: MockIndex) -> None:
    res = resolution(mock_index)
    for named in [
        {},
        {"publisher": "mock"},
        {"iri": LIBRARY, "publisher": "mock", "name": "library"},
    ]:
        with pytest.raises(TypeError, match="versions()"):
            sysand.versions(path=tmp_path, resolution=res, **named)  # type: ignore[call-overload]
    # Only spellings an index can route are accepted
    with pytest.raises(ValueError, match="Foo & Bar"):
        sysand.versions(
            path=tmp_path, publisher="Foo & Bar", name="library", resolution=res
        )
    with pytest.raises(ValueError, match="invalid IRI `mock/library`"):
        sysand.versions(path=tmp_path, iri="mock/library", resolution=res)
    assert mock_index.requests("*/versions.json") == []


def test_versions_not_found(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(IRI, "1.0.0")

    with pytest.raises(sysand.NotFoundError) as excinfo:
        sysand.versions(
            path=tmp_path, iri="urn:kpar:absent", resolution=resolution(mock_index)
        )
    assert excinfo.value.wrote is False

    with pytest.raises(sysand.NotFoundError):
        sysand.versions(
            path=tmp_path, iri=IRI, resolution=sysand.Resolution(use_index=False)
        )
    assert mock_index.requests("*/versions.json") == [
        MockIndex.versions_path("urn:kpar:absent")
    ]


def test_versions_auth(
    tmp_path: Path, mock_index: MockIndex, monkeypatch: pytest.MonkeyPatch
) -> None:
    mock_index.publish(IRI, "1.0.0")
    mock_index.require_bearer("s3cret")
    res = resolution(mock_index)
    glob = mock_index.url + "**"

    with pytest.raises(sysand.AuthError):
        sysand.versions(path=tmp_path, iri=IRI, resolution=res)

    listing = sysand.versions(
        path=tmp_path,
        iri=IRI,
        resolution=res,
        auth=sysand.AuthPolicy.bearer(url_glob=glob, token="s3cret"),
    )
    assert listing["versions"] == ["1.0.0"]

    monkeypatch.setenv("SYSAND_CRED_TEST", glob)
    monkeypatch.setenv("SYSAND_CRED_TEST_BEARER_TOKEN", "s3cret")
    listing = sysand.versions(
        path=tmp_path,
        iri=IRI,
        resolution=res,
        auth=sysand.AuthPolicy.from_env(keyring=False),
    )
    assert listing["versions"] == ["1.0.0"]


def test_versions_index_protocol_error(tmp_path: Path, mock_index: MockIndex) -> None:
    mock_index.publish(IRI, "1.0.0")
    path = MockIndex.versions_path(IRI)
    good = json.loads(
        json.dumps(
            {
                "versions": [
                    {
                        "version": v,
                        "usage": [],
                        "kpar_size": mock_index.kpar_size(IRI, "1.0.0"),
                        "kpar_digest": mock_index.kpar_digest(IRI, "1.0.0"),
                    }
                    for v in ("1.0.0", "2.0.0")
                ]
            }
        )
    )
    # Valid JSON that violates the protocol: ascending order.
    mock_index.override(path, json.dumps(good).encode())
    with pytest.raises(sysand.IndexProtocolError) as excinfo:
        sysand.versions(path=tmp_path, iri=IRI, resolution=resolution(mock_index))
    assert excinfo.value.wrote is False

    mock_index.override(path, b"{not json")
    with pytest.raises(sysand.IndexProtocolError):
        sysand.versions(path=tmp_path, iri=IRI, resolution=resolution(mock_index))
