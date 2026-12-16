"""Offline release checks use real files and never follow a link to the network."""

import tempfile
import unittest
from pathlib import Path

from audit_astro_release import SITEMAP, audit

ORIGIN = "https://shop.example.test"


class ReleaseAuditTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def page(self, route, html, title=None):
        file = self.root / route.lstrip("/") / "index.html"
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(
            f'<title>{title or route}</title><link rel="canonical" href="{ORIGIN}{route}">{html}',
            encoding="utf-8",
        )

    def sitemap(self, *routes):
        entries = "".join(f"<url><loc>{ORIGIN}{route}</loc></url>" for route in routes)
        (self.root / "sitemap.xml").write_text(f'<urlset xmlns="{SITEMAP[1:-1]}">{entries}</urlset>')

    def test_local_index(self):
        self.page("/", "")
        self.sitemap("/")
        index = self.root / "sitemap.xml"
        index.rename(self.root / "sitemap-1.xml")
        xml = f'<sitemapindex xmlns="{SITEMAP[1:-1]}"><sitemap><loc>{ORIGIN}/sitemap-1.xml</loc></sitemap></sitemapindex>'
        index.write_text(xml)
        self.assertEqual(audit(self.root, ORIGIN)["problems"], {})
        for ref in ("../sitemap-1.xml", "https://other.test/x"):
            index.write_text(xml.replace(ORIGIN + "/sitemap-1.xml", ref))
            with self.assertRaises(ValueError):
                audit(self.root, ORIGIN)

    def test_depth_and_internal_fragments(self):
        self.page("/", '<a href="/parts/?page=1#items">Index</a><a href="https://elsewhere.test/">Other</a>')
        self.page("/parts", '<div id="items"></div><base href="/parts/"><a href="a">A</a>')
        self.page("/parts/a", '<a href="/index.html">Home</a><a href="/manual.pdf">Download</a>')
        (self.root / "manual.pdf").write_bytes(b"fixture")
        self.sitemap("/", "/parts", "/parts/a")
        result = audit(self.root, ORIGIN)
        self.assertEqual(result["click_depth"], {0: 1, 1: 1, 2: 1})
        self.assertEqual(result["distinct_internal_edges"], 3)
        self.assertEqual(result["problems"], {})

    def test_disconnected_cycle_is_unreachable_even_with_incoming_links(self):
        self.page("/", '<a href="/missing">Broken</a><a href="#unknown">Section</a>')
        self.page("/a", '<a href="/b">B</a>', "Same")
        self.page("/b", '<a href="/a">A</a>', "same")
        self.page("/orphan", '<meta name="robots" content="noindex,follow"><a href="/orphan">Self</a>')
        self.sitemap("/", "/a", "/a", "/obsolete")
        problems = audit(self.root, ORIGIN)["problems"]
        self.assertEqual(problems["unreachable_from_home"], ["/a", "/b", "/orphan"])
        self.assertEqual(problems["no_incoming_links"], ["/orphan"])
        self.assertEqual(problems["noindex"], ["/orphan"])
        self.assertEqual(problems["missing_target"], [["/", "/missing"]])
        self.assertEqual(problems["missing_fragment"], [["/", "#unknown"]])
        self.assertEqual(problems["duplicate_title"], [["/a", "/b"]])
        self.assertEqual(problems["unknown_in_sitemap"], [ORIGIN + "/obsolete"])
        self.assertEqual(problems["duplicate_in_sitemap"], [ORIGIN + "/a"])
        self.assertEqual(problems["missing_from_sitemap"], [ORIGIN + "/b", ORIGIN + "/orphan"])

    def test_private_and_symlinked_candidates_are_rejected(self):
        self.page("/", "")
        with self.assertRaises(ValueError):
            audit(self.root, ORIGIN)
        (self.root / "sitemap.xml").symlink_to(self.root / "index.html")
        with self.assertRaises(ValueError):
            audit(self.root, ORIGIN)


if __name__ == "__main__":
    unittest.main()
