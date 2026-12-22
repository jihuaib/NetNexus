const { encodeFrame, decodeFrame } = require('./codec');

const MAX_NEIGHBORS = 256;
const MAX_FRAMES_PER_POLL = 32;

function validateConfig(config) {
    if (!config || typeof config.interfaceId !== 'string' || !config.interfaceId.trim()) {
        throw new Error('请选择 LLDP 网卡');
    }
    if (config.mode === 'listen') return;
    if (config.mode !== 'both') throw new Error('请选择 LLDP 工作模式');
    if (!Number.isInteger(config.interval) || config.interval < 5 || config.interval > 3600) {
        throw new Error('发送间隔应为 5–3600 秒的整数');
    }
    if (!Number.isInteger(config.ttl) || config.ttl < 2 * config.interval || config.ttl > 65535) {
        throw new Error('TTL 应为发送间隔的至少两倍，最大为 65535 秒');
    }
    if (typeof config.systemName !== 'string' || !config.systemName.trim()) throw new Error('请填写系统名称');
}

class LldpSession {
    constructor(openTransport, now = Date.now) {
        this.openTransport = openTransport;
        this.now = now;
        this.transport = null;
        this.neighbors = new Map();
        this.txCount = 0;
        this.rxCount = 0;
        this.config = null;
    }

    start(config) {
        if (this.transport) throw new Error('LLDP 已在运行');
        validateConfig(config);
        const transport = this.openTransport(config.interfaceId);
        try {
            const sourceMac = transport.mac.toLowerCase().replace(/-/gu, ':');
            const settings = { ...config, sourceMac, chassisId: config.chassisId || sourceMac };
            this.frame = settings.mode === 'both' ? encodeFrame(settings) : null;
            this.shutdownFrame = this.frame ? encodeFrame(settings, 0) : null;
            this.txCount = 0;
            this.rxCount = 0;
            this.config = settings;
            this.transport = transport;
            if (this.frame) this.advertise(this.now());
            return this.getState();
        } catch (error) {
            this.transport = null;
            transport.close();
            throw error;
        }
    }

    advertise(now) {
        this.transport.send(this.frame);
        this.txCount++;
        this.nextSend = now + this.config.interval * 1000;
    }

    poll() {
        if (!this.transport) return;
        const now = this.now();
        if (this.frame && now >= this.nextSend) this.advertise(now);
        this.expire(now);
        // Bound work per tick so a busy link cannot starve stop requests.
        for (let i = 0; i < MAX_FRAMES_PER_POLL; i++) {
            const frame = this.transport.read();
            if (!frame) break;
            const peer = decodeFrame(frame);
            if (!peer || peer.sourceMac === this.config.sourceMac) continue;
            this.rxCount++;
            // LLDP identifies a remote port by the chassis and port TLVs, not the Ethernet source.
            this.neighbors.delete(peer.id);
            if (!peer.ttl) continue;
            if (this.neighbors.size >= MAX_NEIGHBORS) this.neighbors.delete(this.neighbors.keys().next().value);
            this.neighbors.set(peer.id, { ...peer, lastSeen: now });
        }
    }

    expire(now) {
        for (const [id, peer] of this.neighbors) {
            if (now >= peer.lastSeen + peer.ttl * 1000) this.neighbors.delete(id);
        }
    }

    getState() {
        const now = this.now();
        this.expire(now);
        return {
            running: Boolean(this.transport),
            config: this.config,
            txCount: this.txCount,
            rxCount: this.rxCount,
            error: '',
            neighbors: Array.from(this.neighbors.values(), peer => ({
                ...peer,
                remaining: peer.ttl - Math.floor((now - peer.lastSeen) / 1000)
            }))
        };
    }

    clearNeighbors() {
        this.neighbors.clear();
        return this.getState();
    }

    stop(error = '') {
        const transport = this.transport;
        this.transport = null;
        this.neighbors.clear();
        if (transport) {
            try {
                if (this.shutdownFrame && !error) {
                    transport.send(this.shutdownFrame);
                    this.txCount++;
                }
            } catch (failure) {
                error = 'LLDP 已停止，但撤销通告发送失败：' + failure.message;
            } finally {
                transport.close();
            }
        }
        return { ...this.getState(), error };
    }
}

module.exports = LldpSession;
