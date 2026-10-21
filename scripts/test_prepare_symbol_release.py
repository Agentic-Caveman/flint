"""Local release preparation contracts; no network or publication."""
import gzip
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

import prepare_symbol_release as release


class ReleasePreparationTests(unittest.TestCase):
    def test_r2_release_origin_matches_runtime_without_github_fallback(self):
        expected = 'https://dl.agenticcaveman.com/flint/symbol-components-v1.0.0'
        self.assertEqual(release.RELEASE_ORIGIN, expected)
        runtime = (Path(__file__).parents[1] / 'crates/flint-runtime/src/symbol_supply/remote.rs').read_text(encoding='utf-8')
        self.assertIn('"' + expected + '"', runtime)
        self.assertNotIn('github.com/Agentic-Caveman/flint/releases/download', runtime)

    def test_r2_asset_plan_preserves_gzip_bytes_and_scopes_object_keys(self):
        with tempfile.TemporaryDirectory() as area:
            path = Path(area) / ('a' * 64 + '.gz')
            path.write_bytes(gzip.compress(b'reviewed payload', mtime=0))
            asset = release.publication_asset(path)
            self.assertEqual(asset['objectKey'], 'flint/symbol-components-v1.0.0/' + path.name)
            self.assertEqual(asset['destination'], release.RELEASE_ORIGIN + '/' + path.name)
            self.assertEqual(asset['sha256'], release.file_digest(path))
            self.assertEqual(asset['contentType'], 'application/gzip')
            self.assertIsNone(asset['contentEncoding'], 'HTTP must not transparently decompress a pinned archive')
            self.assertEqual(asset['cacheControl'], 'public, max-age=31536000, immutable')
            for name, content_type in [('manifest-pin.json', 'application/json'), ('metadata.zip', 'application/zip'), ('SHA256SUMS', 'text/plain; charset=utf-8')]:
                other = Path(area) / name
                other.write_bytes(b'bytes')
                self.assertEqual(release.publication_asset(other)['contentType'], content_type)

    def test_immutable_output_refuses_changed_bytes(self):
        with tempfile.TemporaryDirectory() as area:
            path = Path(area) / 'asset'
            release.write_immutable(path, b'first')
            release.write_immutable(path, b'first')
            with self.assertRaises(ValueError):
                release.write_immutable(path, b'changed')
            self.assertEqual(path.read_bytes(), b'first')

    def test_gopls_payload_checks_entrypoint_and_embedded_notices(self):
        payload = b'MZ' + b'controlled binary'
        notice = 'upstream license\n'
        sha = lambda b: hashlib.sha256(b).hexdigest()
        manifest = {'entrypoint': 'gopls.exe', 'entrypointSha256': sha(payload),
                    'archiveFormat': 'gzip', 'target': 'windows-x86_64',
                    'files': [{'path': 'gopls.exe', 'size': len(payload), 'sha256': sha(payload), 'executable': True},
                              {'path': 'LICENSE', 'size': len(notice), 'sha256': sha(notice.encode())}],
                    'embeddedFiles': [{'path': 'LICENSE', 'content': notice}], 'notices': ['LICENSE']}
        release.verify_gopls_payload(gzip.compress(payload, mtime=0), manifest)
        with self.assertRaises(ValueError):
            release.verify_gopls_payload(gzip.compress(payload + b'tamper', mtime=0), manifest)
        manifest['embeddedFiles'][0]['content'] = 'changed'
        with self.assertRaises(ValueError):
            release.verify_gopls_payload(gzip.compress(payload, mtime=0), manifest)

    def test_metadata_zip_is_deterministic_and_exact(self):
        entries = {'manifests/pin.json': b'{"pinned":true}\n', 'catalog-v1.json': b'{}\n'}
        first = release.metadata_zip(entries)
        self.assertEqual(first, release.metadata_zip(dict(reversed(list(entries.items())))))
        import io
        with zipfile.ZipFile(io.BytesIO(first)) as archive:
            self.assertEqual(set(archive.namelist()), set(entries))
            for name, data in entries.items():
                self.assertEqual(archive.read(name), data)

    def test_online_candidate_changes_only_gopls_delivery(self):
        records = [{'componentId': 'typescript', 'artifactSource': {'kind': 'https', 'url': 'https://registry.npmjs.org/exact.tgz'}, 'target': 'windows-x86_64'},
                   {'componentId': 'gopls', 'artifactSource': {'kind': 'offline-bundle'}, 'target': 'windows-x86_64'}]
        original = {'schemaVersion': 1, 'components': records}
        candidate = release.online_candidate(original, {'windows-x86_64': 'abc.gz'})
        self.assertEqual(candidate['components'][0], original['components'][0])
        self.assertEqual(original['components'][1]['artifactSource']['kind'], 'offline-bundle')
        self.assertEqual(candidate['components'][1]['artifactSource']['url'], release.RELEASE_ORIGIN + '/abc.gz')

    def test_remote_manifest_assets_are_exact_content_addressed_bytes(self):
        data = b"pinned manifest"
        pin = hashlib.sha256(data).hexdigest()
        entries = {"manifests/x/" + pin + ".json": data, "catalog-v1.json": b"{}"}
        self.assertEqual(release.manifest_assets(entries), {"manifest-" + pin + ".json": data})
        with self.assertRaises(ValueError):
            release.manifest_assets({"manifests/x/wrong.json": data})

    def test_admitted_catalog_is_idempotent_and_unreviewed_gopls_url_is_refused(self):
        name = 'a' * 64 + '.gz'
        row = {'componentId': 'gopls', 'target': 'windows-x86_64',
               'artifactSource': {'kind': 'https', 'url': release.RELEASE_ORIGIN + '/' + name}}
        release.validate_gopls_delivery(row, name)
        catalog = {'schemaVersion': 1, 'components': [row]}
        self.assertEqual(release.online_candidate(catalog, {'windows-x86_64': name}), catalog)
        release.validate_gopls_delivery({'artifactSource': {'kind': 'offline-bundle'}}, name)
        for url in ['https://example.com/' + name, release.RELEASE_ORIGIN + '/wrong.gz']:
            with self.assertRaisesRegex(ValueError, 'reviewed R2'):
                release.validate_gopls_delivery({'artifactSource': {'kind': 'https', 'url': url}}, name)

    def test_unsafe_catalog_path_is_rejected(self):
        for segment in ['../escape', '/absolute', 'a\\b', '', '..']:
            with self.assertRaises(ValueError):
                release.segment(segment)


if __name__ == '__main__':
    unittest.main()
