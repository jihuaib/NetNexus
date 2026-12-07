import { analyzeRoute } from './bgpRouteAnalysis';

self.onmessage = ({ data }) => {
    try {
        self.postMessage({ result: analyzeRoute(data) });
    } catch (error) {
        self.postMessage({ error: error.message });
    }
};
