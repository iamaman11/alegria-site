#!/usr/bin/env python3
"""Regression tests for the staging-only Cloudflare deployment boundary."""
from __future__ import annotations

import hashlib
import json
import os
import shutil
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import subprocess

from deploy_seo_static_cloudflare import (
    CLOUD_CONFIG, EXPECTED_ACCOUNT, EXPECTED_ORIGIN, main, preflight,
    prepare_cf_project, prepare_public_assets, run_cf_deploy, static_worker_name, validate_release, verify_with_retry,
)


class CloudflareStaticDeploymentSmoke(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory(prefix="alegria-cf-static-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name) / "releases"
        self.root.mkdir()
        self.release = self.root / "approved-123-published"
        self.release.mkdir()
        # The immutable marker is a byte-level contract. Text writes on
        # Windows silently translate LF to CRLF and mask the safety tests.
        (self.release / ".alegria_static_site").write_bytes(
            b"alegria_immutable_release@1\n"
        )
        (self.release / "index.html").write_text(
            '<!doctype html><html lang="ru"><head><link rel="canonical" '
            f'href="{EXPECTED_ORIGIN}/"></head><body><h1>Проверка</h1></body></html>',
            encoding="utf-8",
        )
        (self.release / "sitemap.xml").write_text(
            '<?xml version="1.0"?><urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">'
            f'<url><loc>{EXPECTED_ORIGIN}/</loc></url></urlset>',
            encoding="utf-8",
        )
        (self.release / "robots.txt").write_text(
            "User-agent: *\nDisallow: /\n", encoding="utf-8"
        )
        self.manifest = {
            "base_url": EXPECTED_ORIGIN, "page_count": 1,
            "pages": [{
                "page_node_key": "test", "revision_id": "revision",
                "canonical_url_path": "/", "title": "Проверка", "status": "published",
            }],
        }
        self.persist_manifest()

    def persist_manifest(self) -> None:
        (self.release / "alegria-static-manifest.json").write_text(
            json.dumps(self.manifest), encoding="utf-8"
        )

    def test_valid_immutable_release_passes_same_public_contract(self) -> None:
        validated = validate_release(
            self.release, root=self.root, expected_origin=EXPECTED_ORIGIN
        )
        self.assertEqual(validated, self.release)
        preflight(validated)

    def bind_astro_documents(self) -> None:
        self.manifest["snapshot_hash"] = "a" * 64
        self.manifest["documents"] = []
        for name in ("index.html", "robots.txt", "sitemap.xml"):
            data = (self.release / name).read_bytes()
            self.manifest["documents"].append({
                "relative_path": name,
                "byte_length": len(data),
                "sha256": hashlib.sha256(data).hexdigest(),
            })
        self.persist_manifest()

    def test_astro_documents_are_bound_to_actual_bytes(self) -> None:
        self.bind_astro_documents()
        validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        with tempfile.TemporaryDirectory() as directory:
            prepare_public_assets(self.release, Path(directory) / "public")
        page = self.release / "index.html"
        original = page.read_bytes()
        page.write_bytes(original.replace(b"<h1>", b"<h2>"))
        with self.assertRaisesRegex(ValueError, "hash mismatch"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                prepare_public_assets(self.release, Path(directory) / "public")

    def test_astro_documents_cannot_be_omitted_or_duplicated(self) -> None:
        self.bind_astro_documents()
        documents = self.manifest["documents"]
        for invalid in (None, documents[:-1], [documents[0], documents[0], documents[2]]):
            self.manifest["documents"] = invalid
            self.persist_manifest()
            with self.assertRaisesRegex(ValueError, "document"):
                validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        del self.manifest["documents"]
        self.persist_manifest()
        with self.assertRaisesRegex(ValueError, "document"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_unapproved_page_is_rejected(self) -> None:
        self.manifest["pages"][0]["status"] = "approved"
        self.persist_manifest()
        with self.assertRaisesRegex(ValueError, "published status"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_incorrect_or_placeholder_origin_is_rejected(self) -> None:
        self.manifest["base_url"] = "https://example.com"
        self.persist_manifest()
        with self.assertRaisesRegex(ValueError, "origin"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_technical_domain_isolated_from_existing_accounts(self) -> None:
        self.assertEqual(EXPECTED_ACCOUNT, "78e5fcb3762c1473113d51838556da74")
        self.assertEqual(
            EXPECTED_ORIGIN,
            "https://alegria-seo-staging.alegria-site.workers.dev",
        )
        config = (CLOUD_CONFIG / "cloudflare.config.ts").read_text(encoding="utf-8")
        self.assertIn(f'accountId: "{EXPECTED_ACCOUNT}"', config)
        self.assertIn("name: workerName", config)
        self.assertIn("ALEGRIA_CF_WORKER_NAME", config)
        self.assertIn("workersDev: true", config)
        self.assertNotIn("domains:", config)
        self.assertNotIn("seo-staging.alegria.by", config)

    def test_previous_account_origin_is_rejected(self) -> None:
        self.manifest["base_url"] = "https://seo-staging.alegria.by"
        self.persist_manifest()
        with self.assertRaisesRegex(ValueError, "origin"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_symlinked_asset_is_rejected(self) -> None:
        (self.release / "unexpected.html").symlink_to(self.release / "index.html")
        with self.assertRaisesRegex(ValueError, "symlinks"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_foreign_release_root_is_rejected(self) -> None:
        with self.assertRaisesRegex(ValueError, "immediate immutable child"):
            validate_release(self.release, root=Path(self.temp.name), expected_origin=EXPECTED_ORIGIN)

    def test_crlf_immutable_marker_is_rejected_even_on_windows(self) -> None:
        (self.release / ".alegria_static_site").write_bytes(
            b"alegria_immutable_release@1\r\n"
        )
        with self.assertRaisesRegex(ValueError, "immutable marker"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_no_immutable_marker_is_rejected(self) -> None:
        (self.release / ".alegria_static_site").unlink()
        with self.assertRaisesRegex(ValueError, "marker"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)

    def test_upload_excludes_internal_release_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            public = prepare_public_assets(self.release, Path(directory) / "public")
            self.assertTrue((public / "index.html").exists())
            self.assertTrue((public / "robots.txt").exists())
            self.assertFalse((public / "alegria-static-manifest.json").exists())
            self.assertFalse((public / ".alegria_static_site").exists())

    def test_nested_first_page_uploads_without_synthetic_homepage(self) -> None:
        route = "/ru/visa/spain/"
        page = self.release / "ru/visa/spain/index.html"
        page.parent.mkdir(parents=True)
        html = (self.release / "index.html").read_text(encoding="utf-8")
        page.write_text(html.replace(f'{EXPECTED_ORIGIN}/"', f'{EXPECTED_ORIGIN}{route.rstrip("/")}"'), encoding="utf-8")
        (self.release / "index.html").unlink()
        sitemap = self.release / "sitemap.xml"
        sitemap.write_text(sitemap.read_text(encoding="utf-8").replace(
            f"<loc>{EXPECTED_ORIGIN}/</loc>", f"<loc>{EXPECTED_ORIGIN}{route.rstrip('/')}</loc>"
        ), encoding="utf-8")
        self.manifest["pages"][0]["canonical_url_path"] = route
        self.persist_manifest()
        preflight(validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN))
        with tempfile.TemporaryDirectory() as directory:
            public = prepare_public_assets(self.release, Path(directory) / "public")
            self.assertEqual(
                {p.relative_to(public).as_posix() for p in public.rglob("*") if p.is_file()},
                {"ru/visa/spain/index.html", "robots.txt", "sitemap.xml"},
            )
            self.assertEqual((public / "ru/visa/spain/index.html").read_bytes(), page.read_bytes())
            self.assertFalse((public / "index.html").exists())

    def test_unlisted_or_missing_public_asset_is_rejected(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            (self.release / "unlisted.html").write_text("not approved", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "exactly match"):
                prepare_public_assets(self.release, Path(directory) / "extra")
            (self.release / "unlisted.html").unlink()
            (self.release / "index.html").unlink()
            with self.assertRaisesRegex(ValueError, "exactly match"):
                prepare_public_assets(self.release, Path(directory) / "missing")

    def add_astro_assets(self) -> dict[str, bytes]:
        assets = {
            "_astro/site.ab12.css": b"body { margin: 0; }",
            "_alegria/media/" + "a" * 64 + ".webp": b"RIFF\x00\x80\xffWEBP",
            "_alegria/media/" + "b" * 64 + ".woff2": b"wOF2\x00\xff",
        }
        self.manifest["assets"] = []
        for name, body in assets.items():
            path = self.release / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)
            self.manifest["assets"].append({
                "relative_path": name, "byte_length": len(body),
                "sha256": hashlib.sha256(body).hexdigest(),
            })
        self.persist_manifest()
        return assets

    def test_astro_css_and_binary_assets_use_existing_public_manifest(self) -> None:
        from check_public_http_readback import public_paths

        assets = self.add_astro_assets()
        preflight(validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN))
        routes = dict(public_paths(self.manifest))
        with tempfile.TemporaryDirectory() as directory:
            public = prepare_public_assets(self.release, Path(directory) / "public")
            for name, body in assets.items():
                self.assertEqual(routes[name], "/" + name)
                self.assertEqual((public / name).read_bytes(), body)

    def test_tampered_astro_binary_and_unlisted_css_are_rejected(self) -> None:
        assets = self.add_astro_assets()
        name, body = next(iter(assets.items()))
        path = self.release / name
        path.write_bytes(b"x" * len(body))
        with self.assertRaisesRegex(ValueError, "asset hash mismatch"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        path.write_bytes(body)
        (self.release / "_astro/extra.css").write_bytes(b"body{}")
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "exactly match"):
                prepare_public_assets(self.release, Path(directory) / "public")

    def test_static_asset_inventory_rejects_traversal_duplicate_and_wrong_type(self) -> None:
        from check_public_http_readback import public_paths

        self.add_astro_assets()
        original = self.manifest["assets"]
        for invalid in (
            original + [original[0]],
            [{"relative_path": "../private.css", "byte_length": 1, "sha256": "a" * 64}],
            [{"relative_path": "_astro/evil.js", "byte_length": 1, "sha256": "a" * 64}],
            [{"relative_path": "_astro/a.css", "byte_length": True, "sha256": "a" * 64}],
            None,
        ):
            with self.subTest(invalid=invalid):
                self.manifest["assets"] = invalid
                with self.assertRaises(ValueError):
                    public_paths(self.manifest)

    def test_private_astro_marker_denies_delivery_even_with_public_manifest(self) -> None:
        self.add_astro_assets()
        (self.release / "_alegria-private-preview").write_bytes(b"private")
        with self.assertRaisesRegex(ValueError, "private Astro preview"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaisesRegex(ValueError, "private Astro preview"):
                prepare_public_assets(self.release, Path(directory) / "public")

    def fake_installed_cf(self, config: Path) -> None:
        for name in ("package.json", "cloudflare.config.ts", "vite.config.ts", "build-entry.js", "route-worker.ts"):
            (config / name).write_text(name, encoding="utf-8")
        (config / "node_modules" / ".bin").mkdir(parents=True)
        (config / "node_modules" / "vite").mkdir()
        (config / "node_modules" / "vite" / "package.json").write_text("{}", encoding="utf-8")

    def test_cf_projects_have_independent_outputs_and_dependency_caches(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            config = workspace / "installed"
            config.mkdir()
            self.fake_installed_cf(config)
            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                first = prepare_cf_project(workspace / "first")
                second = prepare_cf_project(workspace / "second")
            for project in (first, second):
                self.assertEqual((project / "vite.config.ts").read_bytes(),
                                 (config / "vite.config.ts").read_bytes())
                self.assertFalse((project / "node_modules").is_symlink())
                self.assertEqual((project / "node_modules" / "vite").resolve(),
                                 (config / "node_modules" / "vite").resolve())
            (first / "node_modules" / ".vite-temp").mkdir()
            (first / ".cloudflare").mkdir()
            self.assertFalse((second / ".cloudflare").exists())
            self.assertFalse((second / "node_modules" / ".vite-temp").exists())
            self.assertFalse((config / ".cloudflare").exists())
            self.assertFalse((config / "node_modules" / ".vite-temp").exists())

    def test_native_cf_build_prebuilt_deploy_only(self) -> None:
        commands = []
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "cf"
            config.mkdir()
            self.fake_installed_cf(config)

            def invoke(argv, **kwargs):
                commands.append(list(argv))
                source = Path(kwargs["env"]["ALEGRIA_CF_PUBLIC_DIR"])
                self.assertTrue((source / "index.html").is_file())
                self.assertFalse((source / "alegria-static-manifest.json").exists())
                self.assertEqual(kwargs["env"]["ALEGRIA_CF_WORKER_NAME"], "alegria-seo-staging")
                self.assertNotEqual(Path(kwargs["cwd"]), config)
                self.assertEqual(kwargs["env"]["npm_config_offline"], "true")
                if argv[1] == "build":
                    output = Path(kwargs["cwd"]) / ".cloudflare/output/v0"
                    output.mkdir(parents=True)
                    (output / "config.json").write_text("{}", encoding="utf-8")
                    shutil.copytree(source, output / "workers/default/assets")
                return subprocess.CompletedProcess(argv, 0)

            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch("deploy_seo_static_cloudflare.subprocess.run", side_effect=invoke):
                    self.assertTrue(run_cf_deploy(Path("/usr/bin/cf"), self.release, origin=EXPECTED_ORIGIN))
        self.assertEqual(
            [argv[1:] for argv in commands],
            [["build"], ["deploy", "--prebuilt", "--mode", "production"]],
        )

    def test_vite_empty_entry_is_removed_before_upload(self) -> None:
        commands = []
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            self.fake_installed_cf(config)

            def invoke(argv, **kwargs):
                commands.append(list(argv))
                source = Path(kwargs["env"]["ALEGRIA_CF_PUBLIC_DIR"])
                if argv[1] == "build":
                    output = Path(kwargs["cwd"]) / ".cloudflare/output/v0"
                    output.mkdir(parents=True)
                    (output / "config.json").write_text("{}", encoding="utf-8")
                    assets = output / "workers/default/assets"
                    shutil.copytree(source, assets)
                    synthetic = assets / "assets/build-entry-abc123.js"
                    synthetic.parent.mkdir(parents=True)
                    synthetic.write_bytes(bytes([10]))
                elif argv[1] == "deploy":
                    assets = Path(kwargs["cwd"]) / ".cloudflare/output/v0/workers/default/assets"
                    self.assertFalse((assets / "assets/build-entry-abc123.js").exists())
                return subprocess.CompletedProcess(argv, 0)

            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch("deploy_seo_static_cloudflare.subprocess.run", side_effect=invoke):
                    self.assertTrue(run_cf_deploy(Path("/usr/bin/cf"), self.release, origin=EXPECTED_ORIGIN))
        self.assertEqual([argv[1] for argv in commands], ["build", "deploy"])

    def test_nonempty_vite_entry_blocks_upload(self) -> None:
        commands = []
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            self.fake_installed_cf(config)

            def invoke(argv, **kwargs):
                commands.append(list(argv))
                source = Path(kwargs["env"]["ALEGRIA_CF_PUBLIC_DIR"])
                output = Path(kwargs["cwd"]) / ".cloudflare/output/v0"
                output.mkdir(parents=True)
                (output / "config.json").write_text("{}", encoding="utf-8")
                assets = output / "workers/default/assets"
                shutil.copytree(source, assets)
                synthetic = assets / "assets/build-entry-abc123.js"
                synthetic.parent.mkdir(parents=True)
                synthetic.write_bytes(b"alert(1)")
                return subprocess.CompletedProcess(argv, 0)

            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch("deploy_seo_static_cloudflare.subprocess.run", side_effect=invoke):
                    self.assertFalse(run_cf_deploy(Path("/usr/bin/cf"), self.release, origin=EXPECTED_ORIGIN))
        self.assertEqual(len(commands), 1)

    def test_stale_build_asset_blocks_public_deployment(self) -> None:
        commands = []
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            self.fake_installed_cf(config)

            def invoke(argv, **kwargs):
                commands.append(list(argv))
                source = Path(kwargs["env"]["ALEGRIA_CF_PUBLIC_DIR"])
                output = Path(kwargs["cwd"]) / ".cloudflare/output/v0"
                output.mkdir(parents=True)
                (output / "config.json").write_text("{}", encoding="utf-8")
                assets = output / "workers/default/assets"
                shutil.copytree(source, assets)
                stale = assets / "obsolete/index.html"
                stale.parent.mkdir(parents=True)
                stale.write_text("old unpublished page", encoding="utf-8")
                return subprocess.CompletedProcess(argv, 0)

            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch("deploy_seo_static_cloudflare.subprocess.run", side_effect=invoke):
                    self.assertFalse(run_cf_deploy(Path("/usr/bin/cf"), self.release, origin=EXPECTED_ORIGIN))
        self.assertEqual(len(commands), 1)
        self.assertEqual(commands[0][1], "build")

    def test_native_upload_only_never_verifies_or_redeploys(self) -> None:
        # Stub the provider command only: validate the actual immutable release
        # and CLI contract without any external account access.
        cf = Path(self.temp.name) / "cf" / "node_modules" / ".bin" / "cf"
        cf.parent.mkdir(parents=True)
        cf.touch()
        argv = [str(self.release), "--release-root", str(self.root),
                "--deploy", "--upload-only"]
        with mock.patch.dict(os.environ, {"CLOUDFLARE_ACCOUNT_ID": EXPECTED_ACCOUNT,
                                          "CLOUDFLARE_API_TOKEN": "fixture",
                                          "SEO_STATIC_BASE_URL": EXPECTED_ORIGIN}):
            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", cf.parents[2]):
                for uploaded in (True, False):
                    with self.subTest(uploaded=uploaded):
                        with mock.patch("deploy_seo_static_cloudflare.run_cf_deploy",
                                        return_value=uploaded) as upload:
                            with mock.patch("deploy_seo_static_cloudflare.verify_with_retry") as readback:
                                self.assertEqual(main(argv), 0 if uploaded else 1)
                                upload.assert_called_once_with(cf, self.release, origin=EXPECTED_ORIGIN)
                                readback.assert_not_called()

    def test_native_destination_is_explicit_and_never_uses_foreign_worker(self) -> None:
        second = "https://alegria-seo-second-site.alegria-site.workers.dev"
        self.assertEqual(static_worker_name(second), "alegria-seo-second-site")
        for invalid in ("", "http://alegria-seo-second-site.alegria-site.workers.dev",
                        "https://site-architect-mcp.alegria-site.workers.dev",
                        "https://alegria-seo-second-site.other.workers.dev",
                        second + "/", second + ":443", second + "?x=1",
                        "https://alegria-seo--invalid.alegria-site.workers.dev"):
            with self.subTest(invalid=invalid):
                with self.assertRaises(ValueError):
                    static_worker_name(invalid)

        cf = Path(self.temp.name) / "cf" / "node_modules" / ".bin" / "cf"
        cf.parent.mkdir(parents=True)
        cf.touch()
        argv = [str(self.release), "--release-root", str(self.root),
                "--deploy", "--upload-only"]
        with mock.patch.dict(os.environ, {"CLOUDFLARE_ACCOUNT_ID": EXPECTED_ACCOUNT,
                                          "CLOUDFLARE_API_TOKEN": "fixture",
                                          "SEO_STATIC_BASE_URL": second}):
            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", cf.parents[2]):
                with mock.patch("deploy_seo_static_cloudflare.run_cf_deploy", return_value=True) as upload:
                    # An admitted artifact for the first origin cannot be
                    # uploaded to the second installed destination.
                    self.assertEqual(main(argv), 1)
                    upload.assert_not_called()
                    for name in ("index.html", "sitemap.xml"):
                        path = self.release / name
                        path.write_text(path.read_text(encoding="utf-8").replace(EXPECTED_ORIGIN, second),
                                        encoding="utf-8")
                    self.manifest["base_url"] = second
                    self.persist_manifest()
                    self.bind_astro_documents()
                    self.assertEqual(main(argv), 0)
                    upload.assert_called_once_with(cf, self.release, origin=second)
                    upload.reset_mock()
                    del os.environ["SEO_STATIC_BASE_URL"]
                    self.assertEqual(main(argv), 1)
                    upload.assert_not_called()

    def test_native_upload_only_rejects_combined_effect_arguments(self) -> None:
        base = [str(self.release), "--release-root", str(self.root), "--upload-only"]
        for extra in ([], ["--deploy", "--previous-release", str(self.release)],
                      ["--deploy", "--report", str(self.root / "report.json")]):
            with self.subTest(extra=extra):
                with mock.patch("deploy_seo_static_cloudflare.run_cf_deploy") as upload:
                    with self.assertRaises(SystemExit) as error:
                        main(base + extra)
                    self.assertEqual(error.exception.code, 2)
                    upload.assert_not_called()

    def test_readback_retries_without_upload(self) -> None:
        report = {"published_page_count": 1}
        with mock.patch("deploy_seo_static_cloudflare.verify", side_effect=[ValueError("not ready"), report]) as readback:
            with mock.patch("deploy_seo_static_cloudflare.time.sleep") as sleep:
                self.assertEqual(verify_with_retry(self.release), report)
                self.assertEqual(readback.call_count, 2)
                sleep.assert_called_once_with(1)

    def test_readback_failure_is_bounded_and_not_accepted(self) -> None:
        with mock.patch("deploy_seo_static_cloudflare.verify", side_effect=ValueError("mismatch")) as readback:
            with mock.patch("deploy_seo_static_cloudflare.time.sleep") as sleep:
                with self.assertRaisesRegex(ValueError, "mismatch"):
                    verify_with_retry(self.release)
                self.assertEqual(readback.call_count, 3)
                self.assertEqual(sleep.call_count, 2)

    def test_offline_prebuilt_command_cannot_upload(self) -> None:
        commands = []
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            self.fake_installed_cf(config)

            def invoke(argv, **kwargs):
                commands.append(list(argv))
                if argv[1] == "build":
                    source = Path(kwargs["env"]["ALEGRIA_CF_PUBLIC_DIR"])
                    output = Path(kwargs["cwd"]) / ".cloudflare/output/v0"
                    output.mkdir(parents=True)
                    (output / "config.json").write_text("{}", encoding="utf-8")
                    shutil.copytree(source, output / "workers/default/assets")
                return subprocess.CompletedProcess(argv, 0)

            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch("deploy_seo_static_cloudflare.subprocess.run", side_effect=invoke):
                    self.assertTrue(run_cf_deploy(Path("/usr/bin/cf"), self.release,
                                                  origin=EXPECTED_ORIGIN, dry_run=True))
        self.assertEqual([argv[1:] for argv in commands],
                         [["build"], ["deploy", "--prebuilt", "--mode", "production", "--dry-run"]])

    def test_route_effects_worker_without_upload(self) -> None:
        # Exercise the actual module and the pinned native build in a
        # disposable project. This is deliberately not release admission.
        subprocess.run(["node", "--test", str(CLOUD_CONFIG / "route-worker.test.mjs")],
                       check=True)
        self.bind_astro_documents()
        self.manifest["route_effects"] = [{"kind": "gone", "path": "/retired"}]
        self.persist_manifest()
        with self.assertRaisesRegex(ValueError, "route effects require"):
            validate_release(self.release, root=self.root, expected_origin=EXPECTED_ORIGIN)
        with tempfile.TemporaryDirectory() as directory:
            workspace = Path(directory)
            public = workspace / "public"
            public.mkdir()
            for name in ("index.html", "robots.txt", "sitemap.xml"):
                shutil.copyfile(self.release / name, public / name)
            project = prepare_cf_project(workspace / "project")
            env = os.environ.copy()
            env.update({
                "CI": "1",
                "ALEGRIA_CF_WORKER_NAME": "alegria-seo-ci-routes",
                "ALEGRIA_CF_PUBLIC_DIR": str(public),
                "ALEGRIA_CF_ROUTE_EFFECTS_JSON": json.dumps([
                    {"kind": "permanent_redirect", "from_path": "/old", "to_path": "/"},
                    {"kind": "gone", "path": "/retired"},
                ]),
            })
            cf = CLOUD_CONFIG / "node_modules" / ".bin" / "cf"
            subprocess.run([str(cf), "build"], cwd=project, env=env, check=True)
            self.assertTrue((project / ".cloudflare/output/v0/config.json").is_file())
            assets = project / ".cloudflare/output/v0/workers/default/assets"
            for name in ("index.html", "robots.txt", "sitemap.xml"):
                self.assertEqual((assets / name).read_bytes(), (public / name).read_bytes())
            self.assertFalse((assets / "route-worker.ts").exists())
            print("CI_CF_ROUTE_WORKER_BUILD=PASS native_entrypoint static_assets no_upload")

    def test_installed_cf_build_preserves_exact_release_bytes(self) -> None:
        # The CI job installs the real pinned CLI before running this test.
        # No account credentials or network upload are required.
        self.bind_astro_documents()
        self.add_astro_assets()
        cf = CLOUD_CONFIG / "node_modules" / ".bin" / "cf"
        self.assertTrue(cf.is_file(), "native cf CLI must be installed before acceptance")
        self.assertTrue(run_cf_deploy(cf, self.release, origin=EXPECTED_ORIGIN, dry_run=True))
        second = "https://alegria-seo-ci-second.alegria-site.workers.dev"
        for name in ("index.html", "sitemap.xml"):
            path = self.release / name
            path.write_text(path.read_text(encoding="utf-8").replace(EXPECTED_ORIGIN, second),
                            encoding="utf-8")
        self.manifest["base_url"] = second
        self.bind_astro_documents()
        self.assertTrue(run_cf_deploy(cf, self.release, origin=second, dry_run=True))
        print("CI_CF_ISOLATED_NATIVE_BUILD=PASS two_origins exact_html_css_binary prebuilt_dry_run no_upload")

    def test_failed_cf_build_never_uploads(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory)
            self.fake_installed_cf(config)
            with mock.patch("deploy_seo_static_cloudflare.CLOUD_CONFIG", config):
                with mock.patch(
                    "deploy_seo_static_cloudflare.subprocess.run",
                    return_value=subprocess.CompletedProcess(["cf", "build"], 1),
                ) as runner:
                    self.assertFalse(run_cf_deploy(Path("/usr/bin/cf"), self.release, origin=EXPECTED_ORIGIN))
                    runner.assert_called_once()


if __name__ == "__main__":
    unittest.main()
