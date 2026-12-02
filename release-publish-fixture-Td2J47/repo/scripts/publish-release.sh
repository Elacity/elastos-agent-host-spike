#!/usr/bin/env node
const fs = require('node:fs');
const args = process.argv.slice(2);
fs.writeFileSync(process.env.ARGUMENT_LOG, JSON.stringify(args));
fs.writeFileSync(process.env.ARGUMENT_LOG + '.delivery', JSON.stringify({ gateway: process.env.ELASTOS_PUBLISHER_GATEWAY, ipns: process.env.ELASTOS_IPNS_NAME }));
const output = args[args.indexOf('--prepare-only') + 1];
fs.mkdirSync(output, { recursive: true });
const c = JSON.parse(fs.readFileSync("/Users/sash/code/wt-p28s6/release-publish-fixture-Td2J47/config.json"));
const platforms = args.flatMap((arg, i) => arg === '--platform-input' ? [args[i + 1].split('=')[0]] : []);
const files = {};
const put = (name, bytes) => {
  fs.writeFileSync(output + '/' + name, bytes);
  files[name] = { size: bytes.length, sha256: require('node:crypto').createHash('sha256').update(bytes).digest('hex') };
};
// The approved source's components.json pin and release copy, as the package build carries them.
for (const p of platforms) put('components-' + p + '.json', Buffer.from(JSON.stringify(Object.assign(
  { schema: 'elastos.components/v1', external: {} }, c.network ? { collaboration_network: c.network.pin } : {}))));
if (c.network) put('collaboration-network-release-v1.json', Buffer.from(c.network.file));
fs.writeFileSync(output + '/signing-input.json', JSON.stringify({ source: { commit: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', tree: 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb' },
  version: args[args.indexOf('--version') + 1], channel: args[args.indexOf('--channel') + 1], files,
  release: { platforms: Object.fromEntries(platforms.map(p => [p, {}])) }, installer: { stamps: {"MAINTAINER_DID":"did:key:z6MktwupdmLXVVqTzCw4i46r4uGyosGXRnR3XjN4Zq7oMMsw","SOURCE_CONNECT_TICKET":"pmrgk3teobxws3tuomrduw33ejuwiir2ei2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbugq2dinbueiwceylemrzhgir2lnox2xl5","PUBLISHER_GATEWAY":"https://fixture.invalid","PUBLISHER_NODE_ID":"4444444444444444444444444444444444444444444444444444444444444444","IPNS_NAME":"fixture-ipns"} } }));
