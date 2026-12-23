// The worker's log level may change during capture. Avoid formatting frames when debug is off.
function isEnabled(logger, level) {
    return typeof logger?.[level] === 'function' && logger.shouldLog?.(level) !== false;
}

function logEvent(logger, level, event, peer, fields) {
    if (!isEnabled(logger, level)) return;
    const data = {
        chassisId: peer?.chassisId,
        portId: peer?.portId,
        sourceMac: peer?.sourceMac,
        ...fields
    };
    // Device-supplied names, descriptions and diagnostics must stay on a single log line.
    const message = 'LLDP ' + JSON.stringify(event).slice(1, -1) + ' ' + JSON.stringify(data);
    logger[level](
        message.replace(/[\u0085\u2028\u2029]/gu, c => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'))
    );
}

module.exports = { isEnabled, logEvent };
