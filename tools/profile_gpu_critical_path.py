#!/usr/bin/env python3
"""One run only. Report timestamp hotspots and static SSA estimates, not driver registers."""
import argparse
import json
import math
import re
import statistics
from pathlib import Path
from compare_gpu_runs import METER, summarize

HOT = re.compile(r'GPU pipeline hotspot .*?queue=(?P<queue>\S+) rank=(?P<rank>\d+) pso_id=(?P<id>\d+) programs=(?P<programs>.*?) frames=(?P<frames>[\d.]+) gpu_ms_per_frame=(?P<ms>[\d.]+) stretches=(?P<stretches>\d+) longest_ms=(?P<longest>[\d.]+)')
LIVE = re.compile(r'shader_ssa_liveness hash=(?P<hash>[0-9a-fA-F]+) passes=(?P<mask>0x[0-9a-fA-F]+) before=Some\(LiveStats \{ peak: (?P<before>\d+),.*?after=Some\(LiveStats \{ peak: (?P<after>\d+),')
GAP = re.compile(r'GPU submission gap attribution .*?queue=(?P<queue>\S+) frames=(?P<frames>[\d.]+) measured_ms=(?P<measured>[\d.]+) gap_ms=(?P<gap>[\d.]+) same_submission_ms=(?P<same>[\d.]+) not_submitted_ms=(?P<unsent>[\d.]+) submitted_ms=(?P<sent>[\d.]+) unknown_ms=(?P<unknown>[\d.]+) partition_valid=(?P<valid>true|false) gap_stretches=(?P<stretches>\d+)')
WAIT = re.compile(r'GPU submission wait attribution .*?queue=(?P<queue>\S+) frames=(?P<frames>[\d.]+) wait_mask=(?P<mask>\d+) submitted_ms=(?P<sent>[\d.]+) late_ms=(?P<late>[\d.]+) stretches=(?P<stretches>\d+)')

def submission_attribution(lines):
    queues = {}
    waits = {}
    invalid = 0
    for line in lines:
        m = GAP.search(line)
        if m:
            if m['valid'] != 'true':
                invalid += 1
                continue
            n = float(m['frames'])
            q = queues.setdefault(m['queue'].strip('"'), dict(windows=0, frames=0., measured=0., gap=0., same=0., unsent=0., sent=0., unknown=0., stretches=0))
            q['windows'] += 1
            q['frames'] += n
            q['stretches'] += int(m['stretches'])
            for k in ('measured','gap','same','unsent','sent','unknown'):
                q[k] += float(m[k])*n
        m = WAIT.search(line)
        if m:
            mask = int(m['mask'])
            if not 0 <= mask <= 7:
                continue
            key = (m['queue'].strip('"'), mask)
            w = waits.setdefault(key, dict(submitted_total_ms=0., late_total_ms=0., stretches=0))
            n = float(m['frames'])
            w['submitted_total_ms'] += float(m['sent'])*n
            w['late_total_ms'] += float(m['late'])*n
            w['stretches'] += int(m['stretches'])
    for q in queues.values():
        for k in ('measured','gap','same','unsent','sent','unknown'):
            q[k+'_ms_per_frame'] = q.pop(k)/max(q['frames'],1)
    return dict(queues=queues, waits=[dict(queue=q,mask=m,**w) for (q,m),w in sorted(waits.items())],
                invalid_partitions=invalid,
                note='Queue intervals may overlap; not additive wall-clock costs. Wait masks describe declared dependencies, not proven causes. All capture windows, not only heavy scenes.')

def analyze(lines, low=4000, high=5999):
    lines = list(lines)
    windows = summarize(lines, low, high)
    groups = {}
    ir = {}
    frame = []
    for line in lines:
        m = METER.search(line)
        if m and low <= int(m['draws']) <= high and m['missing']==m['building']=='0':
            frame.append(float(m['frame_ms']))
        m = HOT.search(line)
        if m:
            key=(m['queue'].strip('"'),int(m['id']),m['programs'].strip('"'))
            r=groups.setdefault(key, {'observations':0,'observed_gpu_ms':0.,'observed_frames':0.,'max_interval_ms':0.})
            r['observations']+=1
            r['observed_gpu_ms']+=float(m['ms'])*float(m['frames'])
            r['observed_frames']+=float(m['frames'])
            r['max_interval_ms']=max(r['max_interval_ms'],float(m['longest']))
        m=LIVE.search(line)
        if m:
            key=(m['hash'].lower(),m['mask'])
            ir[key]={'hash':key[0],'mask':key[1],'peak_before':int(m['before']),'peak_after':int(m['after'])}
    ranked={}
    for (queue,id,programs), r in groups.items():
        ranked.setdefault(queue,[]).append(dict(pso_id=id,programs=programs,**r))
    for rows in ranked.values():
        rows.sort(key=lambda r:(-r['observed_gpu_ms'],r['pso_id']))
        del rows[20:]
    pressure=sorted(ir.values(),key=lambda r:-r['peak_after'])
    for r in pressure:
        r['peak_change']=r['peak_after']-r['peak_before']
    return {'windows':windows,'window_frame_ms_stddev':statistics.pstdev(frame) if len(frame)>1 else None,
            'window_frame_ms_p95_nearest_rank':sorted(frame)[math.ceil(.95*len(frame))-1] if len(frame)>=20 else None,
            'submission_attribution':submission_attribution(lines), 'top20_by_queue':ranked,'static_ssa_pressure_top20':pressure[:20],
            'ssa_observations_unique_shader_mask':len(ir),
            'note':'Top-20 reports omit other PSOs. Observed totals are lower bounds; intervals can include intervening work. IDs are session-local. SSA peak is not hardware register count/spills. Window statistics are not per-frame percentiles.'}
def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument('logs',type=Path,nargs='+',help='stdout/stderr of the SAME process, or one launcher log')
    p.add_argument('--min-draws',type=int,default=4000)
    p.add_argument('--max-draws',type=int,default=5999)
    a=p.parse_args()
    if not 0<=a.min_draws<=a.max_draws:p.error('invalid bounds')
    lines=[]
    for f in a.logs:
        lines.extend(f.read_text(encoding='utf-8-sig',errors='replace').splitlines())
    print(json.dumps(analyze(lines,a.min_draws,a.max_draws),indent=2))
if __name__=='__main__':main()
