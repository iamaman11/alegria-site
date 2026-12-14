"""Exercise the actual MCP stdio endpoint without provider or database access."""
import html
import json
from pathlib import Path
import subprocess
import sys
from copy import deepcopy

HERE = Path(__file__).resolve().parent
TOOL = "site_architect_plan_preview"


def fixture(name):
    return json.loads((HERE / f"{name}.json").read_text(encoding="utf-8"))


def exercise(server):
    def send(**fields):
        server.stdin.write(json.dumps({"jsonrpc": "2.0", **fields}) + "\n")
        server.stdin.flush()

    def request(method, **params):
        nonlocal sequence
        sequence += 1
        send(id=sequence, method=method, params=params)
        reply = json.loads(server.stdout.readline())
        assert reply["id"] == sequence and "error" not in reply, reply.get("error")
        return reply["result"]

    def preview(current, edits, failed=False):
        result = request("tools/call", name=TOOL, arguments={"current": current, "edits": edits})
        assert result["isError"] is failed, result.get("structuredContent")
        report = result["structuredContent"]
        assert report["write_started"] is False
        if failed:
            return report["diagnostic"]
        assert report["status"] == "offline_preview_only" and not report["snapshot_verified"]
        assert not report["changes"]["orphan_page_keys"] and not report["changes"]["conflict_keys"]
        return report["changes"]

    sequence = 0
    request("initialize", protocolVersion="2025-11-25", capabilities={},
            clientInfo={"name": "planning-example", "version": "1"})
    send(method="notifications/initialized")
    page = request("tools/list")
    while TOOL not in {t["name"] for t in page["tools"]}:
        page = request("tools/list", cursor=page["nextCursor"])

    empty, create = fixture("empty"), fixture("create")
    project = fixture("project")
    immigration, housing = fixture("topics")
    source_tool = "site_architect_source_preview"
    assert source_tool in {t["name"] for t in page["tools"]}
    sources = fixture("sources")
    assert len(sources) == 2
    for topic, source in zip([immigration, housing], sources):
        assert source["scope"]["topic_key"] == topic["topic_key"]
        response = request("tools/call", name=source_tool, arguments={
            "scope": source["scope"], "source_url": source["origin_reference"],
            "observed_at_utc_seconds": source["observed_at_utc_seconds"],
            "html": f"<main><p>{html.escape(source['text'])}</p></main><footer>Menu</footer>",
        })
        assert not response["isError"], response
        report = response["structuredContent"]
        assert report["status"] == "offline_preview_only"
        assert not report["source_authenticated"] and not report["write_started"]
        assert report["import_input"] == source

    def fresh(topic):
        assert topic["site_key"] == project["site_key"]
        scope = {"site_key": project["site_key"], "topic_key": topic["topic_key"],
                 "market": "us", "locale": project["locales"][0]}
        return {**empty, "scope": scope}

    guides = preview(fresh(immigration), create)
    homes = preview(fresh(housing), fixture("housing"))
    assert (len(guides["pages"]), len(guides["links"])) == (5, 10)
    assert (len(homes["pages"]), len(homes["links"])) == (2, 2)
    # Even the same authored keys in two subjects have different identities.
    other = preview(fresh(housing), create)
    assert {p["key"] for p in guides["pages"]}.isdisjoint(p["key"] for p in other["pages"])
    foreign = deepcopy(create)
    foreign["links"][0]["to"] = {"kind": "existing", "page_node_key": homes["pages"][0]["key"]}
    assert preview(fresh(immigration), foreign, True) == {
        "code": "planning.unknown_link_page", "item_index": 0}

    first = preview(empty, create)
    assert (len(first["pages"]), len(first["links"])) == (5, 10)
    assert sum(link["after"]["required"] for link in first["links"]) == 8

    invalid = deepcopy(create)
    invalid["links"][1]["to"]["key"] = "work"
    assert preview(empty, invalid, True) == {"code": "planning.invalid_link", "item_index": 1}
    bad_scope = deepcopy(empty)
    bad_scope["scope"]["applicant_profile"] = "general"
    assert preview(bad_scope, create, True) == {"code": "planning.invalid_scope", "item_index": None}
    assert preview(empty, create) == first

    saved = fixture("readback")
    paths = {p["page_node_key"]: p["canonical_url_path"] for p in saved["tree"]["page_nodes"]}
    assert paths == {p["key"]: p["after"]["url_path"] for p in first["pages"]}
    revision = preview(saved, fixture("revise"))
    assert len(revision["pages"]) == 2
    for change in revision["pages"]:
        before = change["before"]
        assert paths.get(change["key"]) == (before["url_path"] if before else None)
        paths[change["key"]] = change["after"]["url_path"]
    assert set(paths.values()) == {"/", "/paths/", "/paths/family/", "/paths/work/", "/process/", "/renew/"}
    links = {link["key"] for link in saved["links"]["links"]}
    for change in revision["links"]:
        if change["before"]:
            links.remove(change["key"])
        if change["after"]:
            links.add(change["key"])
    assert len(links) == 13
    print(json.dumps({"paths": paths, "links": sorted(links)}, indent=2))


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit("Run python3 check.py PATH_TO_CLI_TOOLS without -O")
    with subprocess.Popen([str(Path(sys.argv[1]).resolve()), "mcp-site-architect"],
                          env={}, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          text=True, encoding="utf-8") as process:
        try:
            exercise(process)
        finally:
            process.stdin.close()
            process.wait(timeout=10)
        assert process.returncode == 0
