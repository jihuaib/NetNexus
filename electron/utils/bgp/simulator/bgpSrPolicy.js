const {
    normalizeSrPolicyNlri,
    normalizeSrPolicyRoute,
    normalizeSrPolicyPath,
    buildSrPolicySequence
} = require('../../../../shared/bgpSrPolicy');

function makeSrPolicyRouteKey(input, afi) {
    const { distinguisher, color, endpoint } = normalizeSrPolicyNlri(input, afi);
    return [distinguisher, color, endpoint].join('|');
}

function* iterateSrPolicyRoutes(config, sequence) {
    if (Array.isArray(config.routes)) {
        if (!config.routes.length) throw new Error('路由列表不能为空');
        // Fully validate explicit inputs before handing any routes to the store.
        yield* config.routes.map(route =>
            normalizeSrPolicyRoute({ ...config, ...route, addressFamily: config.addressFamily })
        );
        return;
    }
    const nlri = sequence ?? buildSrPolicySequence(config);
    const path = normalizeSrPolicyPath(config);
    for (let i = 0; i < nlri.count; i++) yield { ...nlri.at(i), ...path };
}

module.exports = { iterateSrPolicyRoutes, makeSrPolicyRouteKey, normalizeSrPolicyNlri };
