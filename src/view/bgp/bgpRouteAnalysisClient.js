import RouteAnalysisWorker from './bgpRouteAnalysis.worker.js?worker';
import { analyzeRoute } from './bgpRouteAnalysis';

// Count only determines where the exact model runs.
export const needsRouteAnalysisWorker = request =>
    request.config
        ? Number(request.config.count) >= 65536
        : request.groups.some(group => Number(group.config.count) >= 65536);

export function runRouteAnalysis(request, signal) {
    if (signal.aborted) return null;
    if (!needsRouteAnalysisWorker(request)) return analyzeRoute(request);
    return new Promise((resolve, reject) => {
        const worker = new RouteAnalysisWorker();
        const finish = (callback, value) => {
            signal.removeEventListener('abort', cancel);
            worker.terminate();
            callback(value);
        };
        const cancel = () => finish(resolve, null);
        signal.addEventListener('abort', cancel, { once: true });
        worker.onmessage = ({ data }) => {
            if (data.error) finish(reject, new Error(data.error));
            else finish(resolve, data.result);
        };
        worker.onerror = event => {
            event.preventDefault();
            finish(reject, new Error(event.message || '无法计算路由组配置'));
        };
        worker.onmessageerror = () => finish(reject, new Error('无法读取路由组校验结果'));
        try {
            // Configuration is stored as JSON and may contain nested Vue proxies.
            worker.postMessage(JSON.parse(JSON.stringify(request)));
        } catch (error) {
            finish(reject, error);
        }
    });
}
