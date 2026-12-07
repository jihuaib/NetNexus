import { findRouteGroupOverlap, getRouteNlriPreview, validateRouteConfig } from './bgpRouteWorkspace';

export function analyzeRoute(request) {
    if (request.operation === 'preview') return getRouteNlriPreview(request.config);
    if (request.operation === 'validate') return validateRouteConfig(request.config);
    const group = request.groups.find(group => group.id === request.groupId);
    const errors = validateRouteConfig(group.config);
    return { errors, overlap: Object.keys(errors).length ? null : findRouteGroupOverlap(request.groups, group.id) };
}
