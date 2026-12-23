const { encodeFrame, decodeFrame, logFrame } = require('./codec');
const { logEvent } = require('./logging');
const PrefixReceiver = require('./prefixReceiver');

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
    constructor(openTransport, now = Date.now, logger) {
        this.openTransport = openTransport;
        this.now = now;
        this.logger = logger;
        this.receiver = new PrefixReceiver(30, logger);
        this.transport = null;
        this.neighbors = new Map();
        this.txCount = 0;
        this.rxCount = 0;
        this.config = null;
        this.error = '';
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
            this.receiver = new PrefixReceiver(settings.mode === 'both' ? settings.interval : 30, this.logger);
            this.neighbors.clear();
            this.error = '';
            this.linkWarning = '';
            this.nextLinkCheck = this.now() + 1000;
            if (this.frame) this.advertise(this.now());
            logEvent(this.logger, 'info', '开始监听', null, {
                interfaceId: settings.interfaceId,
                mode: settings.mode,
                sourceMac
            });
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
        logFrame(this.logger, this.config.interfaceId, this.frame);
        this.nextSend = now + this.config.interval * 1000;
    }

    checkLink(now) {
        if (!this.neighbors.size && !this.linkWarning) return;
        if (now < this.nextLinkCheck || !this.transport.isLinkUp) return;
        this.nextLinkCheck = now + 1000;
        // Some drivers leave the capture handle open on cable removal. LLDP TTL
        // expiry is not a substitute for a link-down notification.
        if (!this.transport.isLinkUp()) {
            if (!this.linkWarning) {
                logEvent(this.logger, 'warn', '链路断开，清除邻居和前缀', null, {
                    interfaceId: this.config.interfaceId,
                    neighbors: this.neighbors.size,
                    prefixes: this.receiver.references.size
                });
                this.receiver.clearLink(now, '链路断开，清除该链路的前缀例外');
                this.neighbors.clear();
                this.transport.close();
                this.linkWarning = '链路已断开，等待原网卡恢复';
            }
        } else if (this.linkWarning) {
            this.transport = this.openTransport(this.config.interfaceId);
            this.linkWarning = '';
            logEvent(this.logger, 'info', '链路恢复，重新监听', null, { interfaceId: this.config.interfaceId });
        }
    }

    poll() {
        if (!this.transport) return;
        const now = this.now();
        this.checkLink(now);
        if (this.linkWarning) return;
        if (this.frame && now >= this.nextSend) this.advertise(now);
        this.readPackets(now);
    }

    readPackets(now) {
        // Bound work per tick so a busy link cannot starve stop requests.
        for (let i = 0; i < MAX_FRAMES_PER_POLL; i++) {
            let packet;
            try {
                packet = this.transport.read();
            } catch (error) {
                if (error.code !== 'LLDP_OVERSIZE' && error.code !== 'LLDP_TRUNCATED') throw error;
                this.expire(error.receivedAt ?? now);
                if (this.receiver.active) {
                    this.receiver.invalid(null, error.message, error.receivedAt ?? now);
                } else logEvent(this.logger, 'error', error.message, null, { interfaceId: this.config.interfaceId });
                continue;
            }
            if (!packet) {
                // A timely refresh or fragment may still be queued if we hit the per-poll limit.
                this.expire(now);
                this.receiver.expire(now);
                break;
            }
            // Capture times distinguish frames that arrive during the same polling interval.
            const { frame = packet, receivedAt = now } = packet;
            this.expire(receivedAt);
            const peer = decodeFrame(frame, this.logger, (invalid, reason) => {
                if (invalid.sourceMac !== this.config.sourceMac)
                    this.receiver.invalid(invalid, reason, receivedAt, frame);
            });
            if (!peer || peer.sourceMac === this.config.sourceMac) continue;
            this.rxCount++;
            logFrame(this.logger, this.config.interfaceId, frame, peer);
            // LLDP identifies a remote port by the chassis and port TLVs, not the Ethernet source.
            if (!peer.ttl) {
                this.removeNeighbor(peer, receivedAt, '收到 TTL=0 关闭通告', frame);
                continue;
            }
            const refresh = this.neighbors.delete(peer.id);
            if (this.neighbors.size >= MAX_NEIGHBORS) {
                this.removeNeighbor(
                    this.neighbors.values().next().value,
                    receivedAt,
                    '邻居表已满，移除最早的邻居',
                    null,
                    'warn'
                );
            }
            logEvent(this.logger, refresh ? 'debug' : 'info', refresh ? '邻居 TTL 刷新' : '邻居创建', peer, {
                interfaceId: this.config.interfaceId,
                systemName: peer.systemName,
                ttl: peer.ttl,
                expiresAt: receivedAt + peer.ttl * 1000
            });
            this.receiver.receive(peer, receivedAt, frame);
            const { update: _update, prefixNotice: _notice, ...neighbor } = peer;
            this.neighbors.set(peer.id, { ...neighbor, lastSeen: receivedAt });
        }
    }

    removeNeighbor(peer, now, reason, frame, level = 'info') {
        const previous = this.neighbors.get(peer.id);
        if (!previous) return;
        logEvent(this.logger, level, reason, peer, {
            interfaceId: this.config.interfaceId,
            systemName: previous.systemName,
            ttl: peer.ttl,
            lastSeen: previous.lastSeen,
            removedAt: now,
            prefixes: this.receiver.prefixCount(peer.id)
        });
        this.neighbors.delete(peer.id);
        this.receiver.removeNeighbor(peer, now, reason, frame);
    }

    expire(now) {
        for (const peer of this.neighbors.values()) {
            const deadline = peer.lastSeen + peer.ttl * 1000;
            if (now >= deadline) this.removeNeighbor(peer, deadline, '邻居 TTL 到期');
        }
    }

    refreshExpired(now) {
        if (!this.transport || this.linkWarning) return;
        // A state request can arrive just before the next poll. Read any queued
        // renewals before expiring a neighbor based on wall time.
        for (const peer of this.neighbors.values()) {
            if (now >= peer.lastSeen + peer.ttl * 1000) {
                this.readPackets(now);
                break;
            }
        }
    }

    getNeighborPrefixes(neighborId) {
        this.refreshExpired(this.now());
        const peer = this.neighbors.get(neighborId);
        let neighbor = null;
        if (peer) {
            const { id, systemName, chassisId, portId, sourceMac } = peer;
            neighbor = { id, systemName, chassisId, portId, sourceMac };
        }
        return {
            running: Boolean(this.transport),
            error: this.error,
            linkWarning: this.linkWarning || '',
            neighbor,
            receiver: this.receiver.getNeighborState(neighborId)
        };
    }

    getState() {
        const now = this.now();
        this.refreshExpired(now);
        return {
            running: Boolean(this.transport),
            config: this.config,
            txCount: this.txCount,
            rxCount: this.rxCount,
            error: this.error,
            receiver: this.receiver.getState(),
            linkWarning: this.linkWarning || '',
            neighbors: Array.from(this.neighbors.values())
                .filter(peer => this.transport && !peer.hidden)
                .map(peer => ({
                    ...peer,
                    prefixCount: this.receiver.prefixCount(peer.id),
                    remaining: Math.max(0, peer.ttl - Math.floor((now - peer.lastSeen) / 1000))
                }))
        };
    }

    clearNeighbors() {
        // Hide existing rows until the next advertisement, without losing the TTL for their prefixes.
        logEvent(this.logger, 'info', '清空邻居列表，保留 TTL 和前缀', null, { neighbors: this.neighbors.size });
        for (const peer of this.neighbors.values()) peer.hidden = true;
        return this.getState();
    }

    stop(error = '') {
        const transport = this.transport;
        this.transport = null;
        if (transport && !error) this.expire(this.now());
        if (error) {
            logEvent(this.logger, 'error', '网卡收发异常，停止监听', null, {
                interfaceId: this.config?.interfaceId,
                error
            });
            this.receiver.clearLink(this.now(), '网卡收发异常，清除该链路的前缀例外');
        } else this.receiver.cancelPending(this.now(), '已停止接收，放弃未完成的前缀更新');
        if (transport) {
            try {
                if (this.shutdownFrame && !error && !this.linkWarning) {
                    transport.send(this.shutdownFrame);
                    this.txCount++;
                    logFrame(this.logger, this.config.interfaceId, this.shutdownFrame);
                }
            } catch (failure) {
                error = 'LLDP 已停止，但撤销通告发送失败：' + failure.message;
                logEvent(this.logger, 'error', '撤销通告发送失败', null, {
                    interfaceId: this.config.interfaceId,
                    error: failure.message
                });
            } finally {
                transport.close();
            }
            logEvent(this.logger, 'info', '停止监听', null, {
                interfaceId: this.config.interfaceId,
                rxCount: this.rxCount,
                txCount: this.txCount
            });
        }
        // Freeze detail views after stop. The main process retains these when the worker exits.
        this.error = error;
        const neighborSnapshots = Array.from(this.neighbors.keys(), id => this.getNeighborPrefixes(id));
        return { ...this.getState(), neighborSnapshots };
    }
}

module.exports = LldpSession;
