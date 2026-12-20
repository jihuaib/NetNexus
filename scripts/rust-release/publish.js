const { execFileSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const yaml = require('js-yaml');
const { verifyReleaseNotes } = require('../generate-release-notes');
const { repository, releases, releaseInfo, verifyArtifacts } = require('./common');

function digest(file, algorithm = 'sha256', encoding = 'hex') {
    return createHash(algorithm).update(fs.readFileSync(file)).digest(encoding);
}

function prepare(info) {
    const { output, windows, version, tag, markdown } = info;
    const file = name => path.join(output, name);
    const signature = name => fs.readFileSync(file(`${name}.sig`), 'utf8').trim();
    const packages = [windows];
    const updates = { 'windows-x86_64': windows };
    for (const arch of ['x64', 'arm64']) {
        packages.push(info.deb(arch), info.server(arch));
        // macOS was not in the 5.0.9 release matrix. Require both files for each included architecture.
        const mac = [`${info.mac(arch)}.dmg`, `${info.mac(arch)}.app.tar.gz`];
        if (mac.some(name => fs.existsSync(file(name)) || fs.existsSync(file(`${name}.sig`)))) {
            packages.push(...mac);
            updates[arch === 'x64' ? 'darwin-x86_64' : 'darwin-aarch64'] = mac[1];
        }
    }
    const assets = packages.flatMap(name => [name, `${name}.sig`]).sort();
    for (const name of assets) {
        const stat = fs.lstatSync(file(name), { throwIfNoEntry: false });
        if (!stat?.isFile() || !stat.size) throw new Error(`Missing or invalid asset: ${name}`);
    }
    verifyArtifacts(packages.map(file));

    const platforms = {};
    for (const [target, name] of Object.entries(updates)) {
        platforms[target] = { url: `${releases}/download/${tag}/${name}`, signature: signature(name) };
    }
    // Bind the release time to the signed installer so re-verifying a draft produces byte-identical feeds.
    const comment = Buffer.from(signature(windows), 'base64').toString().split('\n')[2];
    const timestamp = /^trusted comment: timestamp:(\d+)\t/u.exec(comment)?.[1];
    const releaseDate = new Date(Number(timestamp) * 1000).toISOString();
    const tauri = { version, notes: markdown, pub_date: releaseDate, platforms };
    const sha512 = digest(file(windows), 'sha512', 'base64');
    const legacy = {
        version,
        minimumSystemVersion: '10.0.0',
        files: [{ url: windows, sha512, size: fs.statSync(file(windows)).size }],
        path: windows,
        sha512,
        releaseDate,
        releaseNotes: markdown
    };
    fs.writeFileSync(file('latest.json'), JSON.stringify(tauri, null, 4) + '\n');
    fs.writeFileSync(file('latest.yml'), yaml.dump(legacy, { lineWidth: -1 }));
    assets.push('latest.json', 'latest.yml');
    const hashes = new Map(assets.map(name => [name, digest(file(name))]));
    const sums = Array.from(hashes, ([name, sha]) => `${sha}  ${name}\n`).join('');
    fs.writeFileSync(file('SHA256SUMS'), sums);
    hashes.set('SHA256SUMS', digest(file('SHA256SUMS')));
    console.log(`Verified ${packages.length} packages for NetNexus ${version} in ${output}`);
    return hashes;
}

function publish(info, hashes, action) {
    const { tag, markdown, output } = info;
    const gh = (args, input) => execFileSync('gh', args, { cwd: output, encoding: 'utf8', input });
    const release = (command, ...args) => ['release', command, tag, '--repo', repository, ...args];
    if (action === '--draft') {
        const title = `NetNexus ${tag}`;
        gh(
            release('create', '--draft', '--verify-tag', '--title', title, '--notes-file', '-', ...hashes.keys()),
            markdown
        );
    }
    const id = gh(release('view', '--json', 'databaseId', '--jq', '.databaseId')).trim();
    if (!/^\d+$/u.test(id)) throw new Error('Cannot determine release ID');
    const remote = JSON.parse(gh(['api', `repos/${repository}/releases/${id}`]));
    if (!remote.draft || remote.prerelease || remote.tag_name !== tag)
        throw new Error(`Expected a stable draft for ${tag}`);
    verifyReleaseNotes(markdown, remote.body);
    if (remote.assets.length !== hashes.size) throw new Error('Draft asset count mismatch');
    for (const asset of remote.assets) {
        if (
            asset.state !== 'uploaded' ||
            !hashes.has(asset.name) ||
            asset.digest !== `sha256:${hashes.get(asset.name)}`
        ) {
            throw new Error(`Draft asset mismatch: ${asset.name}`);
        }
    }
    if (action === '--publish') {
        gh(release('edit', '--verify-tag', '--draft=false', '--latest'));
        console.log(`Published ${releases}/tag/${tag}`);
    } else {
        console.log(`Verified draft for ${tag}. Review it before running npm run release:rust -- --publish.`);
    }
}

function main(args) {
    if (args.length > 1 || (args.length && !['--draft', '--publish'].includes(args[0]))) {
        throw new Error('Usage: npm run release:rust -- [--draft | --publish]');
    }
    const info = releaseInfo();
    const hashes = prepare(info);
    if (args.length) publish(info, hashes, args[0]);
}

if (require.main === module) {
    try {
        main(process.argv.slice(2));
    } catch (error) {
        console.error(error.message);
        process.exitCode = 1;
    }
}

module.exports = { prepare, publish };
