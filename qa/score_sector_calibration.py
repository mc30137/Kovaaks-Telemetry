"""Retrospective same-clock interval comparison QA, pure Python; no player data.

Every historical row contributes its [a,b) increment, never its best at another
position. Calibration maxima are measured in standardized *excess*, across all
tested hypotheses in one held-out game, solely for multiplicity control.
"""
import argparse
import math
import random
import statistics
import sys


def greater(a, b):
    # 使用 sys.float_info.epsilon 兼容 Python 3.8（math.ulp 为 3.9+）
    return a - b > (16 * sys.float_info.epsilon) * max(1., abs(a), abs(b))


def draw(rng, kind, d):
    if kind == 'sparse':
        return [rng.choices([0, 1, 4, -2], [66, 25, 5, 4])[0] for _ in range(d)]
    if kind == 'fatigue':
        # No between-game drift. The opening, middle and finish have different means.
        return [round(rng.gauss([14, 9, 4][min(2, 3*i//d)], 2.0), 2) for i in range(d)]
    v = rng.gauss(0, 2)
    row = []
    for _ in range(d):
        v = .86*v + rng.gauss(0, 1)
        row.append(round(8 + v + (8 if rng.random() < .035 else 0), 2))
    return row


def prefix(row):
    p = [0.]
    for x in row:
        p.append(p[-1] + x)
    return p


def reference(rows):
    d = len(rows[0])
    split = len(rows)//2
    cal_n = len(rows)-split
    assert min(split,cal_n) >= 20
    early = [prefix(row) for row in rows]
    cal_max = [-math.inf]*cal_n
    cells = []
    for w in range(d, 0, -1):
        for a in range(d + 1 - w):
            b = a + w
            v = [r[b]-r[a] for r in early]
            train = sorted(v[:split])
            get95 = lambda xs: xs[math.ceil(.95*len(xs))-1]
            c = get95(train)
            s = max(.005, c-train[math.ceil(.5*len(train))-1])
            for j, x in enumerate(v[split:]):
                cal_max[j] = max(cal_max[j], (x-c)/s)
            cells.append((a,b,max(v),get95(sorted(v)),c,s))
    k = (1+cal_n)//20
    critical = sorted(cal_max)[-k]
    return [(a,b,pb,q,max(q,c+critical*s)) for a,b,pb,q,c,s in cells]


def support_table(rows, cur):
    """Minimal historical two-opportunity windows at this position, no surrogate bins."""
    d = len(cur)
    n = len(rows)
    mean = [sum(v)/n for v in zip(*rows)]
    counts = [sum(x > 0 for x in v) for v in zip(*rows)]
    c = prefix(cur)
    ref = prefix(mean)
    opportunity = [d+1]*d
    v = 0
    end = 0
    for a in range(d):
        while end < d and v < 2*n:
            v += counts[end]
            end += 1
        if v >= 2*n:
            opportunity[a] = end
        v -= counts[a]
    cap = [d]*(d+1)
    for a in reversed(range(d)):
        cap[a] = cap[a+1]
        b = opportunity[a]
        if b <= d and not greater(c[b]-c[a], ref[b]-ref[a]):
            cap[a] = min(cap[a],b-1)
    edge = [greater(x,max(0.,m)) for x,m in zip(cur,mean)]
    def ok(a,b):
        return (edge[a] and edge[b-1] and (b==a+1 or opportunity[a]<=b<=cap[a]))
    return ok


def evaluate(cells, prior, cur):
    """Each returned length is the longest candidate, not the number of windows."""
    c = prefix(cur)
    ok = support_table(prior,cur)
    out = [0]*5  # raw P95 / multiple-adjusted / sustained P95 / true PB / any one-second PB
    for a,b,pb,q,cut in cells:
        w=b-a
        s=c[b]-c[a]
        record=greater(s,pb)
        above=greater(s,q)
        calibrated=above and greater(s,cut)
        if above and not out[0]: out[0]=w
        if calibrated and not out[1]: out[1]=w
        if record and not out[3]: out[3]=w
        if record and w==1: out[4]=1
        if (calibrated or record) and greater(s,0.):
            sustained=ok(a,b)
            if calibrated and sustained and not out[2]: out[2]=w

        if all(out): break
    return out


def simulate(groups, future, seed, d=60):
    rng = random.Random(seed)
    for kind in ('fatigue','sparse','correlated'):
        log = {'stationary':[], 'boost':[]}
        for _ in range(groups):
            rows = [draw(rng,kind,d) for _ in range(60)]
            cells = reference(rows)
            for _ in range(future):
                raw = draw(rng,kind,d)
                # Equal-length known finish improvement in matched halves. Frozen references.
                boosted = [x+(0 if i<d//2 else (1. if kind=='sparse' else 2.))
                           for i,x in enumerate(raw)]
                log['stationary'].append(evaluate(cells,rows,raw))
                log['boost'].append(evaluate(cells,rows,boosted))
        for label,rows in log.items():
            for metric,ls in zip(('raw_p95','joint_p95','supported_p95','raw_pb','any_1s_pb'), zip(*rows)):
                hits=[i for i in ls if i]
                print(f'{kind:10} {label:10} {metric:14} {len(hits):4}/{len(ls)}'
                      f' ({len(hits)/len(ls):5.1%}); median={statistics.median(hits) if hits else 0:g}s;'
                      f' 1s={sum(i==1 for i in hits)}, 2s={sum(i==2 for i in hits)}, 3–5s={sum(3<=i<=5 for i in hits)}, 6–19s={sum(6<=i<20 for i in hits)}, 20+s={sum(i>=20 for i in hits)}')


def walk_forward(seed,d):
    rng=random.Random(seed+13)
    rows=[draw(rng,'fatigue',d) for _ in range(130)]
    flags,first=[],None
    for i,cur in enumerate(rows):
        if i<40: continue
        r = evaluate(reference(rows[:i]),rows[:i],cur)
        flags.append(tuple(x!=0 for x in r))
        if i==69: first=r
    assert first == evaluate(reference(rows[:69]), rows[:69], rows[69])
    print('walk-forward strictly earlier, eligible/total=90/130; raw/joint/supported-P95, true aligned PB / any 1s PB',
          tuple(map(sum,zip(*flags))))


if __name__ == '__main__':
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument('--groups',type=int,default=30)
    p.add_argument('--future',type=int,default=16)
    p.add_argument('--seed',type=int,default=62023)
    opts = p.parse_args()
    simulate(opts.groups,opts.future,opts.seed)
    walk_forward(opts.seed,60)
