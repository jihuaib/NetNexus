const DEFAULT_LOG_FILE_SETTINGS = Object.freeze({
    logMaxSizeMb: 5,
    logMaxFiles: 3
});

const LOG_FILE_LIMITS = Object.freeze({
    logMaxSizeMb: Object.freeze({ min: 1, max: 1024 }),
    logMaxFiles: Object.freeze({ min: 1, max: 100 })
});

function normalizeLogFileSettings(settings) {
    return Object.fromEntries(
        Object.entries(LOG_FILE_LIMITS).map(([key, { min, max }]) => {
            const value = settings?.[key];
            return [
                key,
                Number.isInteger(value) && value >= min && value <= max ? value : DEFAULT_LOG_FILE_SETTINGS[key]
            ];
        })
    );
}

module.exports = { DEFAULT_LOG_FILE_SETTINGS, LOG_FILE_LIMITS, normalizeLogFileSettings };
