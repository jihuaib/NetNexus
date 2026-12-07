const { startGoBgpTool } = require('./gobgp-tool');

async function startGoBgpPeer({ port, localAs = 65002, peerAs = 65001, routerId = '192.0.2.2' }) {
    const peer = await startGoBgpTool('sr-policy', [
        '-port',
        String(port),
        '-local-as',
        String(localAs),
        '-peer-as',
        String(peerAs),
        '-router-id',
        routerId
    ]);
    return {
        snapshot(afi) {
            if (afi !== 1 && afi !== 2) throw new Error(`Unsupported SR Policy AFI ${afi}`);
            return peer.request(afi);
        },
        close: peer.close
    };
}

module.exports = { startGoBgpPeer };
