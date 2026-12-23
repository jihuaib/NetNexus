const { logEvent } = require('./logging');

// The session owns LLDP TTLs. Keep each remote port's prefixes and fragments
// together so losing one neighbor never withdraws another port's advertisements.
const MAX_FRAMES = 5;
const MAX_EXCEPTIONS = 4096;
const HISTORY_LIMIT = 32;

function addressFamily(prefix) {
    return prefix.includes(':') ? 6 : 4;
}

class PrefixReceiver {
    constructor(intervalSeconds = 30, logger) {
        this.timeoutMs = intervalSeconds * 1000;
        this.logger = logger;
        this.history = [];
        this.sequence = 0;
        this.ports = new Map();
        this.references = new Map();
        this.warning = '';
    }

    get active() {
        return this.ports.size > 0;
    }

    record(outcome, detail, now, peer, frame, delta) {
        const update = peer?.update;
        const entry = {
            id: ++this.sequence,
            receivedAt: now,
            neighborId: peer?.portId ? peer.id : '',
            chassisId: peer?.chassisId || '',
            sourceMac: peer?.sourceMac || '',
            portId: peer?.portId || '',
            rawHex: frame?.toString('hex') || '',
            periodic: update?.periodic ?? null,
            start: update?.start ?? null,
            more: update?.more ?? null,
            prefixes: update?.prefixes || [],
            outcome
        };
        const row = (added = [], removed = []) => {
            let message = detail;
            if (outcome === 'applied') message += ` · 新增 ${added.length} · 移除 ${removed.length}`;
            if (outcome === 'reset') message += '，移除 ' + removed.length + ' 条不可达前缀';
            if (peer?.prefixNotice) message += ' · ' + peer.prefixNotice;
            return { ...entry, detail: message, added, removed };
        };
        // A withdrawal can remove a prefix from this neighbor but leave it in the union.
        const summary = row(delta?.added, delta?.removed);
        const shared =
            delta && (delta.gained.length !== delta.added.length || delta.lost.length !== delta.removed.length);
        const local = shared ? row(delta.gained, delta.lost) : summary;
        this.history.unshift({ summary, local });
        if (this.history.length > HISTORY_LIMIT) this.history.pop();
    }

    clearLink(now, reason) {
        // Keep each reset attributable to a single neighbor, including its removed prefixes.
        for (const { peer } of this.ports.values()) this.removeNeighbor(peer, now, reason);
        this.warning = '';
    }

    // Report changes to the visible union, including a removal only on the last withdrawal.
    replacePrefixes(port, next) {
        const gained = [...next].filter(prefix => !port.exceptions.has(prefix));
        const lost = [...port.exceptions].filter(prefix => !next.has(prefix));
        const added = gained.filter(prefix => !this.references.has(prefix));
        const removed = lost.filter(prefix => this.references.get(prefix) === 1);
        if (this.references.size + added.length - removed.length > MAX_EXCEPTIONS) return null;
        for (const prefix of gained) this.references.set(prefix, (this.references.get(prefix) || 0) + 1);
        for (const prefix of lost) {
            const count = this.references.get(prefix) - 1;
            if (count) this.references.set(prefix, count);
            else this.references.delete(prefix);
        }
        port.exceptions = next;
        return { added, removed, gained, lost };
    }

    logChanges(peer, delta, event, { periodic, ...fields }) {
        // For diagnostics count this neighbor's changes, including prefixes still held by another peer.
        const { gained, lost } = delta;
        const changed = gained.length || lost.length;
        const level = periodic && !changed ? 'debug' : 'info';
        if (periodic !== undefined) fields.type = periodic ? '周期' : '即时';
        logEvent(this.logger, level, event, peer, {
            ...fields,
            added: gained.length,
            removed: lost.length,
            total: this.prefixCount(peer.id)
        });
        if (changed) {
            logEvent(this.logger, 'debug', 'NVIDIA 前缀变化明细', peer, { added: gained, removed: lost });
        }
    }

    finishPending(port, now, reason) {
        const pending = port.pending;
        port.pending = null;
        if (pending?.startedAt !== undefined) {
            logEvent(this.logger, 'debug', 'NVIDIA 前缀重组定时器停止', port.peer, {
                reason,
                frames: pending.frames,
                elapsedMs: now - pending.startedAt
            });
        }
    }

    removeNeighbor(peer, now, reason, frame) {
        const port = this.ports.get(peer.id);
        if (!port) return;
        this.finishPending(port, now, reason);
        const delta = this.replacePrefixes(port, new Set());
        this.ports.delete(peer.id);
        if (delta.lost.length) this.logChanges(peer, delta, 'NVIDIA 邻居前缀已清理', { reason });
        this.record('reset', reason, now, peer, frame, delta);
        this.warning = '';
    }

    discard(reason, now, peer, frame, level = 'warn', outcome = 'discarded') {
        const chassisId = peer?.chassisId;
        const port = this.ports.get(peer?.id);
        this.warning = `${reason}（机箱 ${chassisId || '未知'}，已收 ${port?.pending?.frames || 0} 帧）`;
        if (port) {
            this.finishPending(port, now, reason);
            port.warning = this.warning;
        }
        if (level) logEvent(this.logger, level, 'NVIDIA 前缀更新已丢弃', peer, { reason: this.warning });
        this.record(outcome, this.warning, now, peer, frame);
    }

    cancelPending(now, reason, level = 'warn') {
        let cancelled = false;
        for (const port of this.ports.values()) {
            if (!port.pending) continue;
            this.discard(reason, now, port.peer, null, level);
            cancelled = true;
        }
        return cancelled;
    }

    invalid(peer, reason, now, frame) {
        // The decoder already logs malformed LLDPDUs. Only capture errors arrive without a peer.
        const level = peer ? null : 'error';
        const detail = reason || 'LLDPDU 格式错误，放弃重组';
        // For truncated captures without an identifiable port, no pending set is safe to reconcile.
        if (!peer?.portId && this.cancelPending(now, detail, level)) return;
        if (!this.ports.get(peer?.id)?.pending && !reason) return;
        this.discard(detail, now, peer, frame, level);
    }

    expire(now) {
        for (const { pending, peer } of this.ports.values()) {
            if (pending && now >= pending.deadline) {
                this.discard('前缀更新重组超时', now, peer, null, 'warn', 'timeout');
            }
        }
    }

    receive(peer, now, frame) {
        this.expire(now);
        if (!peer.update && !peer.prefixNotice) return;
        // The wire ID includes both subtypes and both raw IDs, even when their display names coincide.
        let port = this.ports.get(peer.id);
        if (!port) {
            port = { exceptions: new Set(), pending: null, lastUpdate: null, sequence: 0, warning: '' };
            this.ports.set(peer.id, port);
        }
        const { id, chassisId, portId, sourceMac } = peer;
        port.peer = { id, chassisId, portId, sourceMac };
        if (!peer.update) return this.discard('未发现有效的前缀更新', now, peer, frame, null);
        const { periodic, start, more, prefixes } = peer.update;
        if (start) {
            if (port.pending) this.discard('收到新的起始帧，放弃未完成的前缀更新', now, port.peer);
            port.pending = { periodic, deadline: now + this.timeoutMs, frames: 0, changes: new Map() };
            if (more) {
                port.pending.startedAt = now;
                logEvent(this.logger, 'debug', 'NVIDIA 前缀重组定时器启动', peer, {
                    type: periodic ? '周期' : '即时',
                    timeoutMs: this.timeoutMs,
                    deadline: port.pending.deadline
                });
            }
        }
        const pending = port.pending;
        if (!pending) return this.discard('前缀更新缺少起始帧', now, peer, frame);
        if (pending.periodic !== periodic) return this.discard('分片的更新类型不一致', now, peer, frame, 'error');
        pending.frames++;
        if (more && pending.frames >= MAX_FRAMES) return this.discard('前缀更新超过 5 帧', now, peer, frame, 'error');
        for (const { prefix, withdraw } of prefixes) {
            if (pending.changes.has(prefix) && pending.changes.get(prefix) !== withdraw) {
                return this.discard('同一前缀的可达性标志冲突', now, peer, frame, 'error');
            }
            pending.changes.set(prefix, withdraw);
        }
        if (pending.startedAt !== undefined) {
            logEvent(this.logger, 'debug', 'NVIDIA 前缀分片已接收', peer, {
                frame: pending.frames,
                more,
                prefixes: prefixes.length,
                uniquePrefixes: pending.changes.size
            });
        }
        // Apply even explicit W operations only once the complete update has arrived.
        if (more) return this.record('pending', `已收第 ${pending.frames} 帧，等待后续分片`, now, peer, frame);
        this.commit(port, now, peer, frame);
    }

    commit(port, now, peer, frame) {
        const { periodic, frames, changes } = port.pending;
        // A flush is a single immediate frame with S=1 and M=0 (§4.3).
        if (!periodic && !changes.size && frames !== 1) {
            return this.discard('空的即时更新必须为单帧，保留已有例外', now, peer, frame);
        }
        const next = new Set(port.exceptions);
        if (!changes.size) {
            // Empty periodic updates reconcile both address families, even when fragmented.
            next.clear();
        } else if (periodic) {
            const families = new Set(Array.from(changes.keys(), addressFamily));
            for (const prefix of next) {
                if (families.has(addressFamily(prefix)) && !changes.has(prefix)) next.delete(prefix);
            }
        }
        for (const [prefix, withdraw] of changes) {
            if (withdraw) next.delete(prefix);
            else next.add(prefix);
        }
        const delta = this.replacePrefixes(port, next);
        if (!delta) {
            return this.discard('前缀例外超出本地容量，本次更新已丢弃', now, peer, frame, 'error');
        }
        const action = periodic ? '周期核对' : changes.size ? '即时更新' : '即时清空';
        this.record('applied', action, now, peer, frame, delta);
        port.sequence = this.sequence;
        port.lastUpdate = {
            chassisId: peer.chassisId,
            portId: peer.portId,
            sourceMac: peer.sourceMac,
            periodic,
            frames,
            receivedAt: now,
            prefixes: Array.from(changes, ([prefix, withdraw]) => ({ prefix, withdraw }))
        };
        this.finishPending(port, now, '重组完成');
        this.logChanges(peer, delta, frames > 1 ? 'NVIDIA 前缀重组完成' : 'NVIDIA 前缀更新完成', {
            periodic,
            frames,
            prefixes: changes.size
        });
        port.warning = '';
        this.warning = '';
    }

    prefixCount(neighborId) {
        return this.ports.get(neighborId)?.exceptions.size || 0;
    }

    getNeighborState(neighborId) {
        const port = this.ports.get(neighborId);
        return {
            exceptions: port ? [...port.exceptions] : [],
            pendingFrames: port?.pending?.frames || 0,
            lastUpdate: port?.lastUpdate || null,
            history: this.history
                .filter(({ local }) => local.neighborId && local.neighborId === neighborId)
                .map(({ local }) => local),
            warning: port?.warning || ''
        };
    }

    getState() {
        let latest;
        let pendingFrames = 0;
        for (const port of this.ports.values()) {
            if (port.lastUpdate && (!latest || port.sequence > latest.sequence)) latest = port;
            pendingFrames += port.pending?.frames || 0;
        }
        return {
            chassisId: latest?.lastUpdate.chassisId || '',
            exceptions: [...this.references.keys()],
            pendingFrames,
            lastUpdate: latest?.lastUpdate || null,
            history: this.history.map(({ summary }) => summary),
            warning: this.warning
        };
    }
}

module.exports = PrefixReceiver;
