import json
import math
import re
import time
import urllib.request
import os
import uuid
from pathlib import Path

fixture_path = Path(__file__).resolve().parents[1] / "app/rust/crates/vector_qdrant/tests/stage3/corpus.json"
fixture = json.loads(fixture_path.read_text(encoding="utf-8"))
origin = os.environ.get("STAGE3_QDRANT_HTTP", "http://127.0.0.1:6333").rstrip("/")
collection = "stage3_242_" + uuid.uuid4().hex
base = f"/collections/{collection}"

def request(method, path, body=None):
    data = None if body is None else json.dumps(body).encode()
    req = urllib.request.Request(origin + path, data=data, method=method, headers={"Content-Type": "application/json"})
    with urllib.request.urlopen(req, timeout=10) as response:
        return json.load(response)

def conditions(query):
    scope = fixture["scope"].copy()
    if query["mode"] == "exact":
        scope["code"] = query["text"]
    return {"must": [{"key": k, "match": {"value": v}} for k, v in scope.items()]}

def terms(text):
    return set(re.findall(r"[^\W_]+", text.casefold()))

def simple(points, query):
    scope = conditions(query)["must"]
    words = terms(query["text"])
    candidates = []
    for doc in points:
        if not all(doc["payload"][entry["key"]] == entry["match"]["value"] for entry in scope):
            continue
        overlap = len(words & terms(doc["payload"]["source_text"]))
        if overlap or query["mode"] == "exact":
            candidates.append((-overlap, doc["payload"]["key"]))
    return [key for _,key in sorted(candidates)[:5]]

def ranked_payloads(query, mode, limit):
    filt = conditions(query)
    text = {"query": {"text": query["text"]}, "using": "source_text", "limit": 16, "filter": filt}
    dense = {"query": query.get("vector"), "limit": 16, "filter": filt}
    payload = {"limit": limit, "filter": filt, "with_payload": True}
    if query["mode"] != "exact":
        if mode == "bm25":
            payload.update(query=text["query"], using=text["using"])
        elif mode == "dense":
            payload["query"] = dense["query"]
        else:
            payload.update(prefetch=[dense, text], query={"fusion": "rrf"})
    return [hit["payload"] for hit in request("POST", base + "/points/query", payload)["result"]["points"]]


def provider(query, mode, limit=5):
    return [hit["key"] for hit in ranked_payloads(query, mode, limit)]


def check_ranking(mode, query, hits):
    """Distinguish a measured lexical miss from a broken fixed-vector contract."""
    keys = set(hits)
    expected = set(query["expected"])
    assert len(keys) == len(hits) <= 5, (mode, query["key"], hits)
    assert not keys.intersection(query["forbidden"]), (mode, query["key"], hits)
    if query["mode"] == "exact":
        assert keys == expected, (mode, query["key"], hits)
    elif mode in ("dense", "hybrid"):
        assert expected <= keys, (mode, query["key"], hits)


def verify_citations(points):
    """Verify every returned locator against the original UTF-8 bytes."""
    originals = {p["payload"]["key"]: p["payload"] for p in points}
    sections = {(r[1], r[2], r[5], r[8]): (r[0], r[9]) for r in fixture["documents"]}
    assert len(sections) == len(originals) == len(points)
    for mode in ("bm25", "dense", "hybrid"):
        checked = relevant = 0
        for query in fixture["queries"]:
            if "expected" not in query:
                continue
            hits = ranked_payloads(query, mode, 5)
            check_ranking(mode, query, [hit["key"] for hit in hits])
            for hit in hits:
                locator = (hit["site"], hit["revision"], hit["source"], hit["page"])
                key, quote = sections[locator]
                assert hit == originals[key], (mode, locator)
                assert all(hit[k] == v for k, v in fixture["scope"].items())
                raw = hit["source_text"].encode("utf-8")
                fragment = quote.encode("utf-8")
                start = len(originals[key]["source_text"].encode("utf-8")) - len(fragment)
                assert start >= 0 and raw[start:] == fragment
                if key == "p1" and query["key"] == "ru-exception":
                    assert start > 4096
                    print(mode, "exception", locator, "UTF-8 range", start, len(raw))
                checked += 1
                relevant += int(key in query["expected"])
        assert checked > 0
        print(mode, "fixture locator and quote matches", checked, "relevant", relevant)


def grouped_current_sources():
    query = next(query for query in fixture["queries"] if query["key"] == "group-limit")
    lexical_scope = conditions(query)
    lexical_scope["must"].append({"key": "code", "match": {"value": "AB-12"}})
    result = request("POST", base + "/points/query/groups", {
        "group_by": "family", "group_size": 1, "limit": query["groupLimit"],
        "filter": lexical_scope, "with_payload": True,
        "prefetch": [
            {"query": query["vector"], "limit": 16, "filter": lexical_scope},
            {"query": {"text": query["text"]}, "using": "source_text", "limit": 16, "filter": lexical_scope},
        ],
        "query": {"fusion": "rrf"},
    })["result"]["groups"]
    groups = {group["id"] for group in result}
    assert groups == set(query["expectedGroups"]), result
    assert all(group["hits"][0]["payload"]["key"] not in query["forbidden"] for group in result)
    print("grouped", sorted(groups), "errors", 0)


def nested_conditions():
    allowed = {"language": "en", "revision": "r2", "status": "active"}
    crossed = [{"language": "en", "revision": "r1", "status": "active"},
               {"language": "fr", "revision": "r2", "status": "active"},
               {"language": "en", "revision": "r2", "status": "withdrawn"}]
    for point, versions in ((1, [allowed]), (3, crossed)):
        request("POST", base + "/points/payload?wait=true",
                {"points": [point], "payload": {"versions": versions}})
    for field in allowed:
        request("PUT", base + "/index?wait=true",
                {"field_name": f"versions[].{field}", "field_schema": "keyword"})
    scope = {"must": [
        {"key": "site", "match": {"value": "north"}},
        {"nested": {"key": "versions", "filter": {"must": [
            {"key": field, "match": {"value": value}} for field, value in allowed.items()
        ]}}},
    ]}
    dense = {"query": [1.0, 0.0, 0.0], "limit": 10, "filter": scope}
    lexical = {"query": {"text": "heated dock"}, "using": "source_text", "limit": 10, "filter": scope}
    for mode in (dense, lexical, {"prefetch": [dense, lexical], "query": {"fusion": "rrf"}, "filter": scope, "limit": 10}):
        rows = request("POST", base + "/points/query", mode)["result"]["points"]
        assert [row["id"] for row in rows] == [1], rows
    print("nested scope, each branch and RRF", [1], "leaks", 0)


def compare_rrf():
    scope = {"must": [{"key": "key", "match": {"any": ["p2", "p4", "p5"]}}]}
    dense = {"query": [1.0, 0.0, 0.0], "limit": 5, "filter": scope}
    lexical = {"query": {"text": "heated weather"}, "using": "source_text", "limit": 5, "filter": scope}

    def query(body):
        return request("POST", base + "/points/query", body)["result"]["points"]

    def fusion(branches):
        return query({"prefetch": branches, "query": {"fusion": "rrf"}, "limit": 5, "filter": scope})

    for text_branch in (lexical, {**lexical, "query": {"text": "unmatched-rare-xyz"}}):
        scores = {}
        for branch in [dense, text_branch]:
            for rank, point in enumerate(query(branch)):
                scores[point["id"]] = scores.get(point["id"], 0) + 1 / (2 + rank)
        expected = sorted(scores, key=lambda identifier: (-scores[identifier], identifier))
        actual = fusion([dense, text_branch])
        # Ties may arrive in either order. Never sort away a ranking inversion.
        assert all(a["score"] >= b["score"] for a, b in zip(actual, actual[1:]))
        actual.sort(key=lambda point: (-point["score"], point["id"]))
        assert [point["id"] for point in actual] == expected, (actual, expected)
        assert all(math.isclose(point["score"], scores[point["id"]], rel_tol=1e-6) for point in actual)
    assert not query({**lexical, "query": {"text": "unmatched-rare-xyz"}})
    try:
        fusion([{**dense, "query": [1.0, 0.0]}, lexical])
    except urllib.error.HTTPError as error:
        assert 400 <= error.code < 500, error
    else:
        raise AssertionError("an incompatible dense branch unexpectedly produced a fused result")
    print("RRF independent rank and scores, empty branch, error branch", "pass")


KEYWORDS = ("key", "site", "revision", "language", "topic", "source", "family", "code", "status")


def prepare_indexes(path):
    for field in KEYWORDS:
        request("PUT", path + "/index?wait=true", {"field_name": field, "field_schema": "keyword"})
    request("PUT", path + "/index?wait=true", {
        "field_name": "source_text",
        "field_schema": {"type": "text", "tokenizer": "word", "lowercase": True, "scoring": True},
    })


def verify_cutover(points):
    """Exercise an isolated alias without touching the service's own collections."""
    alias = collection + "_read"
    candidate = collection + "_candidate"
    candidate_base = "/collections/" + candidate
    alias_base = "/collections/" + alias
    delete = {"delete_alias": {"alias_name": alias}}

    def switch(target, initial=False):
        actions = [] if initial else [delete]
        actions.append({"create_alias": {"collection_name": target, "alias_name": alias}})
        result = request("POST", "/collections/aliases", {"actions": actions})
        assert result["result"]

    def complete(path, expected):
        schema = request("GET", path)["result"]["payload_schema"]
        if any(schema.get(k, {}).get("data_type") != "keyword" for k in KEYWORDS):
            return False
        if schema.get("source_text", {}).get("data_type") != "text":
            return False
        count = request("POST", path + "/points/count", {"exact": True})["result"]["count"]
        if count != len(expected):
            return False
        rows = request("POST", path + "/points", {
            "ids": [p["id"] for p in expected], "with_payload": True, "with_vector": True,
        })["result"]
        by_id = {row["id"]: row for row in rows}
        return len(by_id) == len(expected) and all(
            p["id"] in by_id and by_id[p["id"]]["payload"] == p["payload"]
            and len(by_id[p["id"]]["vector"]) == len(p["vector"])
            and all(math.isclose(a, b, abs_tol=1e-6)
                    for a, b in zip(by_id[p["id"]]["vector"], p["vector"]))
            for p in expected
        )

    def cutover(expected):
        if not complete(candidate_base, expected):
            return False
        switch(candidate)
        return True

    next_points = [{**p, "payload": {**p["payload"], "generation": "candidate"}} for p in points]
    request("PUT", candidate_base, {"vectors": {"size": 3, "distance": "Dot"}})
    try:
        switch(collection, initial=True)
        try:
            assert complete(alias_base, points)
            target = candidate_base + "/points?wait=true"
            prepare_indexes(candidate_base)
            request("PUT", target, {"points": next_points[:-1]})
            assert not cutover(next_points) and complete(alias_base, points)
            damaged = {**next_points[-1], "vector": [1.0, 0.0, 0.0]}
            request("PUT", target, {"points": [damaged]})
            assert not cutover(next_points) and complete(alias_base, points)
            for _ in range(2):
                request("PUT", target, {"points": next_points})
            switched = cutover(next_points)
            assert switched and complete(alias_base, next_points)
            switch(collection)
            assert complete(alias_base, points)
            print("alias cutover: incomplete and corrupt refused, retry, switch and rollback passed")
        finally:
            request("POST", "/collections/aliases", {"actions": [delete]})
    finally:
        request("DELETE", candidate_base)


def main():
    if not __debug__:
        raise RuntimeError("Run acceptance with Python assertions enabled")
    points = []
    for row in fixture["documents"]:
        key, site, revision, lang, topic, source, group, code, page, clause, vector = row
        prefix = ("Standard engineering reference. See the table of contents for scope and terminology. " * 200) if key in {"p1","p3","p6","p7"} else ""
        points.append({"id": int(key[1:]),"vector":vector,"payload":{
            "key":key,"site":site,"revision":revision,"language":lang,"topic":topic,"source":source,
            "family":group,"code":code,"page":page,"source_text":prefix+clause,"status":"active"}})
    request("PUT", base, {"vectors":{"size":3,"distance":"Dot"}})
    try:
        prepare_indexes(base)
        request("PUT", base+"/points?wait=true", {"points":points})
        snapshot = request("POST", base + "/snapshots?wait=true")["result"]
        print("server", request("GET", "/")["version"], "points", len(points),
              "fixture_bytes", fixture_path.stat().st_size,
              "vector_bytes", len(points)*3*4, "snapshot_bytes", snapshot["size"])
        request("DELETE", base + "/snapshots/" + snapshot["name"] + "?wait=true")
        for mode in ("text","bm25","dense","hybrid"):
            latencies=[]
            expected=found=returned=queries=0
            for query in fixture["queries"]:
                if "expected" not in query:
                    continue
                for _ in range(25):
                    start=time.perf_counter_ns()
                    hits=simple(points, query) if mode=="text" else provider(query,mode)
                    latencies.append((time.perf_counter_ns()-start)/1e6)
                    check_ranking(mode, query, hits)
                queries += 1
                relevant=set(hits) & set(query["expected"])
                found+=len(relevant)
                returned+=len(hits)
                expected+=len(query["expected"])
                print(mode,query["key"],hits,len(relevant))
            print(mode, json.dumps({"found":found,"expected":expected,"returned":returned,
                "precision_at_5":found/(queries*5),"precision_returned":found/returned,
                "recall_at_5":found/expected,"n":len(latencies),
                "p95_ms":round(sorted(latencies)[math.ceil(len(latencies)*.95)-1],3),"voyage_calls":0}))
        verify_citations(points)
        verify_cutover(points)
        grouped_current_sources()
        nested_conditions()
        compare_rrf()
    finally:
        request("DELETE",base)

if __name__ == "__main__":
    main()
