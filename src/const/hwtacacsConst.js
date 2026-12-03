export const DEFAULT_VALUES = {
    PORT: 49,
    SHARED_SECRET: 'testing123',
    MAX_HISTORY: 500,
    IDLE_TIMEOUT_MS: 120000
};

export const HWTACACS_SUB_EVT_TYPES = {
    REQUEST_RECEIVED: 1,
    SERVER_STATUS: 2,
    HISTORY_CLEARED: 3,
    SESSION_UPDATED: 4
};

export const HWTACACS_EVENT_PAGE_ID = {
    CONFIG: 1,
    REQUEST_LOG: 2,
    SESSION: 3
};

export const HWTACACS_REQUEST_STATUS = {
    ACCEPTED: 'accepted',
    REJECTED: 'rejected',
    PENDING: 'pending',
    ACCOUNTED: 'accounted',
    ERROR: 'error',
    IGNORED: 'ignored'
};
