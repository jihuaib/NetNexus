import { intersectRouteSequences } from './bgpRouteRange';

// A counter is linear between repeats and wraps. Keep whole stretches together so checking
// two large route groups does not require building either list of generated NLRI.
function indexRange(sequence, first, last) {
    const bounds = sequence.fields.map(({ start, step, repeat, cycle }) => {
        const from = Math.floor(first / repeat);
        const to = Math.floor(last / repeat);
        const wraps = cycle > 0 && Math.floor(from / cycle) !== Math.floor(to / cycle);
        const low = wraps ? 0 : cycle ? from % cycle : from;
        const high = wraps ? cycle - 1 : cycle ? to % cycle : to;
        const min = start + BigInt(low) * step;
        const max = start + BigInt(high) * step;
        const stride = min === max ? 0n : repeat === 1 && !wraps ? step : null;
        return { min, max, stride };
    });
    return { sequence, first, last, bounds, linear: bounds.every(field => field.stride !== null) };
}

function linearSequence(range) {
    return {
        start: range.bounds.map(field => field.min),
        step: range.bounds.map(field => field.stride),
        count: BigInt(range.last - range.first + 1)
    };
}

function combinedPeriod(a, b, limit) {
    if (a >= limit || b >= limit) return limit;
    let x = a,
        y = b;
    while (y) [x, y] = [y, x % y];
    return Math.min(limit, (a / x) * b);
}

// With a known offset between the two row indices, compare fields by their cadence.
// Zero means they never match. Otherwise the equality pattern repeats after this period.
function comparisonPeriod(a, b, offset, limit) {
    if (a.step === b.step && a.repeat === b.repeat && a.cycle === b.cycle) {
        const ticks = Math.floor(offset / a.repeat);
        const shifts = offset % a.repeat ? [ticks, ticks + 1] : [ticks];
        // floor((i + offset) / repeat) differs from floor(i / repeat) by one of
        // the shifts above. A wrap can subtract one cycle from this difference.
        const differences = new Set();
        for (const shift of shifts) {
            const advance = a.cycle ? ((shift % a.cycle) + a.cycle) % a.cycle : shift;
            differences.add(a.step * BigInt(advance));
            if (a.cycle && advance) differences.add(a.step * BigInt(advance - a.cycle));
        }
        if (!differences.has(a.start - b.start)) return 0;
        return differences.size === 1 ? 1 : Math.min(limit, a.repeat * (a.cycle || 1));
    }
    const period = field => (field.step === 0n ? 1 : field.cycle ? field.repeat * field.cycle : limit);
    return combinedPeriod(period(a), period(b), limit);
}

export function intersectSrPolicySequences(left, right) {
    const aRange = indexRange(left, 0, left.count - 1);
    const bRange = indexRange(right, 0, right.count - 1);
    // Repeats and wraps change the order but preserve each field's possible values.
    // For instance, two cyclic endpoint counters can use disjoint odd/even addresses.
    const values = (range, axis) => {
        const { min, max } = range.bounds[axis];
        const { step } = range.sequence.fields[axis];
        return { start: [min], step: [step], count: step ? (max - min) / step + 1n : 1n };
    };
    if (aRange.bounds.some((_, i) => !intersectRouteSequences(values(aRange, i), values(bRange, i)))) return null;

    function visit(a, b, aligned = false) {
        if (a.bounds.some(({ min, max }, i) => min > b.bounds[i].max || max < b.bounds[i].min)) return null;
        if (a.linear && b.linear) {
            const x = linearSequence(a);
            const match = intersectRouteSequences(x, linearSequence(b));
            if (!match) return null;
            const axis = x.step.findIndex(step => step > 0n);
            const offset = axis === -1 ? 0 : Number((match[axis] - x.start[axis]) / x.step[axis]);
            return a.sequence.at(a.first + offset);
        }
        if (aligned) {
            // The common linear field forces equal relative offsets in both ranges.
            const half = Math.ceil((a.last - a.first + 1) / 2);
            return (
                visit(
                    indexRange(left, a.first, a.first + half - 1),
                    indexRange(right, b.first, b.first + half - 1),
                    true
                ) || visit(indexRange(left, a.first + half, a.last), indexRange(right, b.first + half, b.last), true)
            );
        }
        // Subdivide only a nonlinear range. Disjoint Color, Endpoint or Distinguisher
        // bands are then discarded before descending into their individual rows.
        if (a.linear || (!b.linear && b.last - b.first > a.last - a.first)) return visit(b, a);
        const mid = Math.floor((a.first + a.last) / 2);
        return visit(indexRange(a.sequence, a.first, mid), b) || visit(indexRange(a.sequence, mid + 1, a.last), b);
    }
    const axis = aRange.bounds.findIndex(({ stride }, i) => stride > 0n && stride === bRange.bounds[i].stride);
    if (axis < 0) return visit(aRange, bRange);

    // The ranges intersect on this axis, so the difference is an exact number of rows.
    const offset = Number((left.fields[axis].start - right.fields[axis].start) / left.fields[axis].step);
    const first = Math.max(0, -offset);
    const end = Math.min(left.count, right.count - offset);
    const length = end - first;
    let period = 1;
    for (let i = 0; i < left.fields.length; i++) {
        const fieldPeriod = comparisonPeriod(left.fields[i], right.fields[i], offset, length);
        if (!fieldPeriod) return null;
        period = combinedPeriod(period, fieldPeriod, length);
    }
    return visit(
        indexRange(left, first, first + period - 1),
        indexRange(right, first + offset, first + offset + period - 1),
        true
    );
}
