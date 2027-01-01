"""Names the functions whose C breaks a rebuilt program: halves the set that is C until one alone does.

halve.py RAS C_FOLDER ORIGINAL TRIAL [-- arguments of `ras run`]

RAS is the `ras` binary, C_FOLDER what `ras decompile` wrote, ORIGINAL the original file and TRIAL
where each rebuilt file is written: beside a copy of the file that names the original's functions,
under the same stem. Give every path in full. `keep.txt` in C_FOLDER is written over.
"""
import json
import os
import subprocess
import sys

if len(sys.argv) < 5:
    sys.exit(__doc__)
ras, folder, original, trial = sys.argv[1:5]
more = sys.argv[6:] if len(sys.argv) > 5 and sys.argv[5] == '--' else ['--frames', '3']
keep = os.path.join(folder, 'keep.txt')


def run(program):
    got = subprocess.run([ras, 'run', program, '--headless', '--quiet', *more], capture_output=True, timeout=900)
    return got.stdout, got.returncode


def rebuild(kept):
    with open(keep, 'w') as out:
        out.write(''.join(name + '\n' for name in sorted(kept)))
    made = subprocess.run([ras, 'rebuild', folder, original, '--out', trial], capture_output=True)
    if made.returncode != 0:
        sys.exit(made.stderr.decode(errors='replace'))


want = run(original)
print('the original:', want[0][:200], want[1], flush=True)
if os.path.exists(keep):
    os.remove(keep)
rebuild([])
every = json.load(open(os.path.join(folder, 'report.json')))['c']
print(len(every), 'functions are C', flush=True)
# With every function kept the file must run as the original: else no trial here means anything.
rebuild(every)
if run(trial) != want:
    sys.exit('the file with nothing replaced already differs: check where TRIAL is and what is beside it')


def broken(c):
    """Whether the program with only `c` as C differs from the original."""
    rebuild(set(every) - set(c))
    return run(trial) != want


found, pool = [], list(every)
while pool and broken(pool):
    part = pool
    while len(part) > 1:
        half = len(part) // 2
        first, second = part[:half], part[half:]
        if broken(first):
            part = first
        elif broken(second):
            part = second
        else:
            print('only together:', ' '.join(part), flush=True)
            break
    if len(part) > 1:
        break
    print('breaks it alone:', part[0], flush=True)
    found.append(part[0])
    pool = [name for name in pool if name != part[0]]
print('found:', ' '.join(found) or 'none')
