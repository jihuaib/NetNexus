import { shallowRef } from 'vue';
import { NO_EVENT_SEQUENCE } from '../transport/events';
import {
    MIB_COMPILE_PROGRESS_EVENT,
    SNMP_EVT_TYPES,
    SNMP_RUNTIME_CHANGED_EVENT,
    SNMP_SUB_EVT_TYPES
} from '../const/snmpConst';
import EventBus from '../utils/eventBus';

const success = data => ({ status: 'success', data });

export function createSnmp(request, onStop) {
    const runtime = shallowRef(null);
    let lastEvent = NO_EVENT_SEQUENCE;
    const progress = new Set();
    const mibRevision = shallowRef(0);
    const getRuntime = () => request('/snmp/runtime');
    const submit = (path, body) => request('/snmp/' + path, 'POST', body);
    const emitTrap = (type, data) => EventBus.emit('snmp:event', success({ type, data }));

    function observeMib(data) {
        if (data.runtimeId === runtime.value?.runtimeId && data.mibRevision > mibRevision.value) {
            mibRevision.value = data.mibRevision;
        }
    }

    function query(action, input) {
        const runtimeId = runtime.value?.runtimeId;
        if (!runtimeId) throw new Error('SNMP 进程状态尚未同步，请稍后重试');
        return submit('query/' + action, { ...input, runtimeId });
    }

    function applyState(state) {
        if (state.seq < (runtime.value?.seq ?? NO_EVENT_SEQUENCE)) return;
        if (state.runtimeId !== runtime.value?.runtimeId) mibRevision.value = 0;
        runtime.value = state;
        observeMib(state);
        EventBus.emit(SNMP_RUNTIME_CHANGED_EVENT, success(state));
        if (!state.running) onStop();
    }

    function resync(state) {
        applyState(state);
        if (state.seq >= lastEvent) {
            lastEvent = state.seq;
            emitTrap(SNMP_SUB_EVT_TYPES.STATS_UPDATED, state);
        }
        EventBus.emit('snmp:resync');
    }

    function reset() {
        runtime.value = null;
        mibRevision.value = 0;
        lastEvent = NO_EVENT_SEQUENCE;
        progress.clear();
        EventBus.emit(SNMP_RUNTIME_CHANGED_EVENT, success({ running: false }));
    }

    function handleEvent(frame) {
        if (frame.data?.status !== 'success' || frame.seq <= lastEvent) return;
        lastEvent = frame.seq;
        const { type, subType, data } = frame.data.data;
        if (type === SNMP_EVT_TYPES.RUNTIME_EVT) {
            applyState({ ...data, seq: frame.seq });
        } else if (type === SNMP_EVT_TYPES.TRAP_EVT) {
            emitTrap(subType, data);
        } else if (type === 'mib:changed') {
            observeMib(data);
        } else if (type === 'mib:compileProgress' && progress.has(data?.progressId)) {
            if (['completed', 'failed'].includes(data.phase)) progress.delete(data.progressId);
            EventBus.emit(MIB_COMPILE_PROGRESS_EVENT, success(data));
        }
    }

    async function compile(path, input) {
        const progressId = crypto.randomUUID();
        const runtimeId = runtime.value?.runtimeId;
        progress.add(progressId);
        let phase = 'failed';
        try {
            const result = await submit(path, { ...input, progressId, runtimeId });
            phase = 'completed';
            observeMib({ runtimeId, mibRevision: (result.summary || result).mibRevision });
            return result;
        } finally {
            // HTTP may finish before the last WebSocket frame or during a reconnect.
            if (progress.delete(progressId)) EventBus.emit(MIB_COMPILE_PROGRESS_EVENT, success({ progressId, phase }));
        }
    }

    async function change(path, running, revision) {
        const state = await request('/snmp/' + path, 'PUT', { running, revision });
        applyState(state);
        return runtime.value;
    }

    return {
        getRuntime,
        mibRevision,
        runtime,
        handleEvent,
        resync,
        reset,
        config: () => request('/snmp/config'),
        save: (input, revision) => request('/snmp/config', 'PUT', input, { 'If-Match': String(revision) }),
        setProcess: (running, revision) => change('runtime', running, revision),
        setTrap: (running, revision) => change('trap/runtime', running, revision),
        upload: input => submit('mibs/upload', input),
        compile: input => compile('mibs/compile', input),
        api: {
            getTrapList: (input = {}) => submit('traps/search', { summaryOnly: true, ...input, includeMib: false }),
            getTrapDetail: id => submit('traps/detail', { id }),
            clearTrapHistory: () => request('/snmp/traps', 'DELETE'),
            getMibStatus: () => request('/snmp/mibs/status'),
            getMibSource: input => submit('mibs/source', input),
            getMibTreeChildren: parentOid => submit('mibs/children', { parentOid }),
            saveMibProject: input => submit('mibs/projects/save', input),
            listMibProjects: () => request('/snmp/mibs/projects'),
            importMibProject: input => compile('mibs/projects/import', input),
            clearMibs: async () => {
                const runtimeId = runtime.value?.runtimeId;
                const result = await request('/snmp/mibs', 'DELETE');
                observeMib({ runtimeId, mibRevision: result.mibRevision });
                return result;
            },
            translateOid: oid => submit('mibs/translate', { oid }),
            sendGetRequest: input => query('get', input),
            sendGetNextRequest: input => query('get-next', input),
            sendWalkRequest: input => query('walk', input),
            sendSetRequest: input => query('set', input),
            listOidInstances: input => query('instances', input)
        }
    };
}
