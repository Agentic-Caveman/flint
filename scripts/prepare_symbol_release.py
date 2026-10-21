"""Prepare reviewed Symbol Components v1 assets locally. Never publishes or downloads.

The active catalog is never modified. An explicitly named online candidate changes
only gopls delivery URLs; promotion remains a separate reviewed release action.
"""
import argparse
import copy
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import shutil
import struct
import zipfile

RELEASE_PREFIX = 'flint/symbol-components-v1.0.0'
RELEASE_BUCKET = 'codedweller-downloads'
RELEASE_ORIGIN = 'https://dl.agenticcaveman.com/' + RELEASE_PREFIX
TARGETS = {'windows-x86_64', 'linux-glibc-x86_64', 'linux-glibc-aarch64'}
COMPONENTS = {'node-runtime', 'typescript', 'typescript-language-server', 'pyright',
              'rust-analyzer', 'rust-toolchain', 'go-toolchain', 'gopls'}


def digest(data):
    return hashlib.sha256(data).hexdigest()


def file_digest(path):
    with path.open('rb') as stream:
        state = hashlib.sha256()
        for block in iter(lambda: stream.read(1024 * 1024), b''):
            state.update(block)
        return state.hexdigest()


def segment(value):
    if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9._-]*', value) or value in {'.', '..'}:
        raise ValueError('unsafe path segment: ' + repr(value))
    return value


def write_immutable(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    if path.exists():
        if path.is_symlink() or path.read_bytes() != data:
            raise ValueError('refusing changed existing output: ' + str(path))
        return
    with path.open('xb') as stream:
        stream.write(data)


def copy_verified(source, destination, expected):
    if source.is_symlink() or file_digest(source) != expected:
        raise ValueError('source artifact digest mismatch: ' + str(source))
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.exists():
        if destination.is_symlink() or file_digest(destination) != expected:
            raise ValueError('refusing changed existing artifact: ' + str(destination))
    else:
        with source.open('rb') as src, destination.open('xb') as dst:
            shutil.copyfileobj(src, dst, 1024 * 1024)
    if file_digest(destination) != expected:
        raise ValueError('copied artifact digest mismatch: ' + str(destination))


def verify_gopls_payload(archive, manifest):
    if manifest['archiveFormat'] != 'gzip':
        raise ValueError('gopls must be a single binary gzip')
    with gzip.GzipFile(fileobj=io.BytesIO(archive)) as stream:
        binary = stream.read(256 * 1024 * 1024 + 1)
    if len(binary) > 256 * 1024 * 1024:
        raise ValueError('gopls binary exceeds bound')
    if digest(binary) != manifest['entrypointSha256']:
        raise ValueError('gopls binary digest mismatch')
    target = manifest['target']
    if target == 'windows-x86_64' and not binary.startswith(b'MZ'):
        raise ValueError('gopls is not PE')
    if target.startswith('linux-'):
        if not binary.startswith(b'\x7fELF') or binary[4:6] != b'\x02\x01':
            raise ValueError('gopls is not little-endian ELF64')
        expected_machine = 183 if target.endswith('aarch64') else 62
        if struct.unpack_from('<H', binary, 18)[0] != expected_machine:
            raise ValueError('gopls ELF target mismatch')
    inventory = {entry['path']: entry for entry in manifest['files']}
    entry = inventory[manifest['entrypoint']]
    if entry['size'] != len(binary) or entry['sha256'] != digest(binary) or not entry['executable']:
        raise ValueError('gopls entrypoint inventory mismatch')
    embedded = {entry['path']: entry['content'].encode() for entry in manifest.get('embeddedFiles', [])}
    for name in manifest['notices']:
        data = embedded[name]
        if digest(data) != inventory[name]['sha256'] or len(data) != inventory[name]['size']:
            raise ValueError('gopls notice inventory mismatch')
    if set(inventory) != {manifest['entrypoint']} | set(embedded):
        raise ValueError('gopls has unexplained inventory files')


def metadata_zip(entries):
    output = io.BytesIO()
    with zipfile.ZipFile(output, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=9) as archive:
        for name, data in sorted(entries.items()):
            path = Path(name)
            if path.is_absolute() or '..' in path.parts or '\\' in name:
                raise ValueError('unsafe metadata archive path')
            info = zipfile.ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            info.compress_type = zipfile.ZIP_DEFLATED
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, data, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    return output.getvalue()


def manifest_assets(entries):
    result = {}
    for name, data in entries.items():
        if name.startswith("manifests/"):
            pin = digest(data)
            if Path(name).name != pin + ".json":
                raise ValueError("manifest export pin mismatch")
            result["manifest-" + pin + ".json"] = data
    return result


def validate_gopls_delivery(row, artifact_name):
    source = row['artifactSource']
    expected = {'kind': 'https', 'url': RELEASE_ORIGIN + '/' + artifact_name}
    if source != {'kind': 'offline-bundle'} and source != expected:
        raise ValueError('gopls delivery differs from the reviewed R2 release origin')


def online_candidate(catalog, names):
    candidate = copy.deepcopy(catalog)
    for record in candidate['components']:
        if record['componentId'] == 'gopls':
            record['artifactSource'] = {'kind': 'https', 'url': RELEASE_ORIGIN + '/' + names[record['target']]}
    return candidate


def publication_asset(path):
    name = segment(path.name)
    if path.is_symlink() or not path.is_file():
        raise ValueError('publication asset must be a regular file')
    content_type = {'.gz': 'application/gzip', '.json': 'application/json',
                    '.zip': 'application/zip'}.get(path.suffix, 'text/plain; charset=utf-8')
    return {'file': name, 'size': path.stat().st_size, 'sha256': file_digest(path),
            'objectKey': RELEASE_PREFIX + '/' + name,
            'destination': RELEASE_ORIGIN + '/' + name,
            'contentType': content_type, 'contentEncoding': None,
            'cacheControl': 'public, max-age=31536000, immutable'}


def json_bytes(value):
    return (json.dumps(value, indent=2, ensure_ascii=False) + '\n').encode()


def prepare(root, output, source_cache=None):
    original = (root / 'catalog-v1.json').read_bytes()
    if original != (root / 'catalog-embedded-v1.json').read_bytes():
        raise ValueError('embedded and release catalogs differ')
    catalog = json.loads(original)
    rows = catalog['components']
    if len(rows) != 24 or {(r['componentId'], r['target']) for r in rows} != {(c, t) for c in COMPONENTS for t in TARGETS}:
        raise ValueError('catalog must contain exactly 24 reviewed combinations')
    entries = {'catalog-v1.json': original}
    names = {}
    payloads = []
    selected = json.loads((root / 'component-selection-v1.json').read_bytes())
    selection_pin = (root / 'component-selection-v1.sha256').read_text().split()[0]
    if digest((root / 'component-selection-v1.json').read_bytes()) != selection_pin:
        raise ValueError('selection pin mismatch')
    for row in rows:
        component, version, target = (segment(row[k]) for k in ('componentId', 'serverVersion', 'target'))
        pin = row['manifestSha256']
        if not re.fullmatch('[0-9a-f]{64}', pin):
            raise ValueError('invalid manifest pin')
        relative = f'manifests/{component}/{version}/{target}/{pin}.json'
        raw = (root / relative).read_bytes()
        if digest(raw) != pin:
            raise ValueError('manifest pin mismatch: ' + relative)
        manifest = json.loads(raw)
        for key in ('componentId', 'serverVersion', 'target', 'entrypoint'):
            if manifest[key] != row[key]:
                raise ValueError('catalog/manifest identity mismatch: ' + key)
        proof_path = f'source-verification/{pin}.json'
        proof_raw = (root / proof_path).read_bytes()
        proof = json.loads(proof_raw)
        if proof['manifestSha256'] != pin or proof['artifactSha256'] != manifest['artifactSha256']:
            raise ValueError('source receipt identity mismatch')
        entries[relative] = raw
        entries[proof_path] = proof_raw
        if component == 'gopls':
            if proof['secondCleanBuildMatched'] is not True or proof['buildRecipe'] != selected['goplsBuild']:
                raise ValueError('gopls clean-build provenance mismatch')
            artifact_name = manifest['artifactSha256'] + '.gz'
            validate_gopls_delivery(row, artifact_name)
            artifact_path = root / 'artifacts' / artifact_name
            if file_digest(artifact_path) != manifest['artifactSha256']:
                raise ValueError('gopls archive digest mismatch')
            verify_gopls_payload(artifact_path.read_bytes(), manifest)
            for embedded in manifest['embeddedFiles']:
                reviewed = root / 'reviewed-notices/gopls' / version / embedded['path']
                if reviewed.read_bytes() != embedded['content'].encode():
                    raise ValueError('gopls reviewed notice mismatch')
            names[target] = artifact_name
            payloads.append((artifact_path, artifact_name, manifest['artifactSha256']))
        elif manifest['source'] != row['artifactSource']['url']:
            raise ValueError('official source URL was changed')
        if source_cache is not None:
            artifact_name = manifest['artifactSha256'] + ('.gz' if manifest['archiveFormat'] == 'gzip' else '')
            source = root / 'artifacts' / artifact_name
            if not source.is_file():
                url = row['artifactSource']['url']
                filename = url.rsplit('/', 1)[1]
                source = source_cache / (digest(url.encode())[:16] + '--' + filename)
                if not source.is_file():
                    source = source_cache / filename
            copy_verified(source, output / 'offline-bundle/artifacts' / artifact_name, manifest['artifactSha256'])
    for directory in ('reviewed-notices',):
        for path in sorted((root / directory).rglob('*')):
            if path.is_symlink():
                raise ValueError('metadata symlink refused')
            if path.is_file():
                entries[path.relative_to(root).as_posix()] = path.read_bytes()
    for name in ('component-selection-v1.json', 'component-selection-v1.sha256'):
        entries[name] = (root / name).read_bytes()
    candidate = json_bytes(online_candidate(catalog, names))
    # Candidate is review material, not a remotely selected mutable catalog.
    entries['catalog-online-candidate-v1.json'] = candidate
    assets = output / 'release-assets'
    for source, name, sha in payloads:
        copy_verified(source, assets / name, sha)
    write_immutable(assets / 'symbol-component-metadata-v1.zip', metadata_zip(entries))
    write_immutable(assets / 'catalog-online-candidate-v1.json', candidate)
    for name, data in manifest_assets(entries).items():
        write_immutable(assets / name, data)
    if source_cache is not None:
        for name, data in entries.items():
            write_immutable(output / 'offline-bundle' / name, data)
    expected_names = {name for _, name, _ in payloads} | set(manifest_assets(entries)) | {
        'symbol-component-metadata-v1.zip', 'catalog-online-candidate-v1.json'}
    if {path.name for path in assets.iterdir()} - expected_names - {'SHA256SUMS', 'publication-proposal.json'}:
        raise ValueError('unexpected files in release output; use a clean directory')
    files = sorted(assets / name for name in expected_names)
    sums = ''.join(file_digest(path) + '  ' + path.name + '\n' for path in files).encode()
    write_immutable(assets / 'SHA256SUMS', sums)
    proposal = {'schemaVersion': 2, 'provider': 'cloudflare-r2', 'bucket': RELEASE_BUCKET,
                'prefix': RELEASE_PREFIX, 'origin': RELEASE_ORIGIN,
                'sourceRepository': 'Agentic-Caveman/flint', 'release': 'symbol-components-v1.0.0',
                'published': False, 'activeCatalogModified': False, 'manifestCount': 24,
                'activeCatalogSha256': digest(original), 'onlineCandidateSha256': digest(candidate),
                'action': 'Upload only listed immutable R2 objects after explicit approval; never overwrite differing bytes or modify llama/chrome objects. Verify public bytes before catalog admission.',
                'assets': [publication_asset(path) for path in files + [assets / 'SHA256SUMS']]}
    write_immutable(assets / 'publication-proposal.json', json_bytes(proposal))
    return proposal


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--source-cache', type=Path, help='Export a self-contained offline bundle using verified cached official archives')
    args = parser.parse_args()
    print(json.dumps(prepare(args.root, args.output, args.source_cache), indent=2))
