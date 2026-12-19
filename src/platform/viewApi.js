export function viewApi(api, messages = {}) {
    const bindings = {};
    for (const [name, operation] of Object.entries(api)) {
        bindings[name] = async (...args) => {
            try {
                const data = await operation(...args);
                return { status: 'success', msg: messages[name] || '', data };
            } catch (error) {
                return { status: 'error', msg: error.message, data: null };
            }
        };
    }
    return Object.freeze(bindings);
}
