#!/usr/bin/python3
"""Runs power-tune and its helper on fake machines and checks what they write. Touches no real setting.
usage: tests/fake.py      needs gcc, tmux, and a release build"""
import os, shutil, subprocess, sys, tempfile, time
here = os.path.dirname(os.path.abspath(__file__)); rel = here + "/../target/release/"
W = tempfile.mkdtemp(prefix="power-tune-"); lib = W + "/lib"; os.mkdir(lib)
subprocess.run(["gcc", "-shared", "-fPIC", "-w", "-o", lib + "/libnvidia-ml.so.1", here + "/fake_nvml.c"], check=True)
C = "/sys/devices/system/cpu"; R = "/sys/class/powercap/intel-rapl:0/"; M = "/sys/class/powercap/intel-rapl-mmio:0/"; F = "/proc/acpi/ibm/fan"
PL1, PL2, WIN = "constraint_0_power_limit_uw", "constraint_1_power_limit_uw", "constraint_0_time_window_us"
BASE = {R + PL1: "51000000", R + PL2: "51000000", R + WIN: "27983872", M + PL1: "5000000", M + PL2: "51000000", C + "/intel_pstate/max_perf_pct": "100", C + "/intel_pstate/no_turbo": "0",
    "/sys/class/hwmon/hwmon0/name": "coretemp", "/sys/class/hwmon/hwmon0/temp1_input": "66999", F: "status:\t\tenabled\nspeed:\t\t4587\nlevel:\t\tauto\ncommands:\tlevel <level>",
    "/sys/module/thinkpad_acpi/parameters/fan_control": "Y", "/etc/power-tune.conf": "",
    **{f"{C}/cpufreq/policy{i}/{k}": v for i in range(8) for k, v in (("scaling_min_freq", "400000"), ("scaling_max_freq", "4900000"), ("scaling_cur_freq", "1200000"), ("cpuinfo_max_freq", "4900000"), ("scaling_governor", "performance"), ("energy_performance_preference", "performance"))}}
CMDS = {"sudo": 'echo sudo >>$FAKE/log; exec "$@"', "pkexec": 'exit 126',
    "powerprofilesctl": 'if [ "$1" = set ]; then echo "profile $2" >>$FAKE/log; echo $2 >$FAKE/prof; else cat $FAKE/prof; fi',
    "prime-select": 'if [ "$1" = query ]; then echo nvidia; else echo "prime $1" >>$FAKE/log; fi',
    "systemctl": 'cat $FAKE/fan; grep -qx active $FAKE/fan',
    "nvidia-settings": 'if [ "$1" = -a ]; then echo "$2" >>$FAKE/log; echo ${2##*=} >$FAKE/pm; else cat $FAKE/pm; fi'}
SBIN = {"power-tune-gpu-priority": f'echo "priority $1" >>$FAKE/log; if [ $1 = on ]; then echo active >$FAKE/fan; echo 15000000 >"$FAKE{R}{PL1}"; echo 25000000 >"$FAKE{R}{PL2}"; else echo inactive >$FAKE/fan; echo 51000000 >"$FAKE{R}{PL1}"; echo 51000000 >"$FAKE{R}{PL2}"; fi',
    "mx330-set-limit": 'l=$(sed -n "s/^LIMIT=//p" $FAKE/etc/power-tune.conf); echo "hook $l" >>$FAKE/log; [ "$l" = 66 ] && { echo FAILED; exit 0; }; echo "mx330-limit: firmware limit set to $l C"'}
count = 0
def make(files={}):
    global count; count += 1; r = f"{W}/m{count}"
    for p, v in {**BASE, **files}.items():
        if v is None: continue
        os.makedirs(os.path.dirname(r + p), exist_ok=True); open(r + p, "w").write(v + "\n")
    for d in ("/usr/local/sbin", "/bin", "/home"): os.makedirs(r + d)
    for n, t in {**{"/bin/" + k: v for k, v in CMDS.items()}, **{"/usr/local/sbin/" + k: v for k, v in SBIN.items()}}.items():
        open(r + n, "w").write("#!/bin/bash\n" + t + "\n"); os.chmod(r + n, 0o755)
    for n, v in (("prof", "balanced"), ("fan", "inactive"), ("pm", "2"), ("log", "")): open(f"{r}/{n}", "w").write(v + "\n" if v else "")
    shutil.copy(rel + "power-tune-helper", r + "/usr/local/sbin/power-tune-helper"); return r
def env(r, **more): return {"PATH": r + "/bin:/usr/bin:/bin", "HOME": r + "/home", "FAKE": r, "POWER_TUNE_ROOT": r, "LD_LIBRARY_PATH": lib, "DISPLAY": ":99", "TERM": "screen-256color", "LANG": "C.UTF-8", **more}
def run(r, prog, *a, inp="y\n", **more):
    p = subprocess.run([rel + prog, *a], input=inp, capture_output=True, text=True, env=env(r, **more)); return p.returncode, p.stdout + p.stderr
def get(r, p): return open(r + p).read().strip()
def conf(r): return sorted(l for l in get(r, "/etc/power-tune.conf").split("\n") if l and l[0] != "#")
def tree(r): return {os.path.join(d, f): open(os.path.join(d, f)).read() for d, _, fs in os.walk(r) for f in fs if "sbin" not in d and not d.endswith("/bin")}
bad = n = 0
def ok(what, got, want):
    global bad, n; n += 1
    if got != want: bad += 1; print("WRONG", what, "\n   got ", got, "\n   want", want)

# nothing is written when any value is refused
for a in (["set"], ["set", "cpuw"], ["set", "cpuw=4"], ["set", "cpuw=52"], ["set", "cpuw=15", "limit=99"], ["set", "nope=1"], ["set", "profile=balanced"], ["set", "cpuw=20", "cpuburst=10"],
          ["set", "fan=on", "fanlevel=3"], ["set", "fan=; rm -rf /"], ["set", "prime=intel"], ["boot"], [], ["apply", "x"], ["set", "fanlevel=0"], ["set", "limit=56"]):
    r = make(); before = tree(r); code, out = run(r, "power-tune-helper", *a); ok(f"refuse {a}", (code, bool(out.strip()), tree(r) == before), (1, True, True))

r = make(); c = run(r, "power-tune-helper", "set", "cpuw=12", "cpuburst=20", "cpumax=3000"); ok("limits", (c, get(r, R + PL1), get(r, R + PL2), get(r, C + "/cpufreq/policy7/scaling_max_freq"), get(r, M + PL1), conf(r)),
    ((0, ""), "12000000", "20000000", "3000000", "5000000", ["CPUBURST=20", "CPUMAX=3000", "CPUW=12"]))
c = run(r, "power-tune-helper", "set", "cpuburst=9"); ok("partner moves", (c[0], get(r, R + PL1), conf(r)), (0, "9000000", ["CPUBURST=9", "CPUMAX=3000", "CPUW=9"]))
c = run(r, "power-tune-helper", "set", "fwcap=on"); ok("firmware cap", (c, get(r, M + PL1), get(r, M + PL2)), ((0, ""), "9000000", "9000000"))
c = run(r, "power-tune-helper", "set", "cpuw=51", "cpuburst=51", "cpumax=4900", "fwcap=off"); ok("stock is not kept", (c, conf(r), get(r, R + PL1)), ((0, ""), [], "51000000"))
r = make(); c = run(r, "power-tune-helper", "set", "turbo=off", "epp=power"); ok("turbo, epp", (c, get(r, C + "/intel_pstate/no_turbo"), get(r, C + "/cpufreq/policy3/energy_performance_preference"), get(r, C + "/cpufreq/policy3/scaling_governor"), conf(r)), ((0, ""), "1", "power", "powersave", ["EPP=power", "TURBO=off"]))
r = make({"/etc/power-tune.conf": "LIMIT=80"}); c = run(r, "power-tune-helper", "set", "limit=75", "cpuw=14"); ok("limit", (c, conf(r), get(r, "/log")), ((0, ""), ["CPUW=14", "LIMIT=75"], "hook 75"))
c = run(r, "power-tune-helper", "set", "limit=66"); ok("refused limit goes back", (c[0], conf(r), get(r, "/log")), (1, ["CPUW=14", "LIMIT=75"], "hook 75\nhook 66\nhook 75"))
r = make({"/etc/power-tune.conf": "CPUW=11\nCPUBURST=18\nEPP=balance_power"}); c = run(r, "power-tune-helper", "set", "fan=on"); ok("own limits win over priority mode", (c, get(r, R + PL1), get(r, R + PL2), get(r, "/log")), ((0, ""), "11000000", "18000000", "priority on"))
c = run(r, "power-tune-helper", "set", "fanlevel=5"); ok("fan level refused", (c[0], "level 5" in get(r, F)), (1, False))
r = make(); c = run(r, "power-tune-helper", "set", "fanlevel=5"); ok("fan level", (c, get(r, F), conf(r)), ((0, ""), "level 5", []))
r = make(); c = run(r, "power-tune-helper", "set", "core=25", "mem=-50", "boot=on"); ok("offsets", (c, get(r, "/nv.core"), get(r, "/nv.mem"), conf(r)), ((0, ""), "25", "-50", ["BOOT=on", "CORE=25", "MEM=-50"]))
c = run(r, "power-tune-helper", "set", "core=30", FAKE_NVML_REFUSE="1"); ok("refused offset is not kept", (c[0], conf(r)), (1, ["BOOT=on", "CORE=25", "MEM=-50"]))
# boot, with the file gpu-settings wrote on this laptop
old = "# written by gpu-settings\nLIMIT=87\nCORE=40\nMEM=0\nBOOT=0\nCPUW=15\nCPUBURST=25\nCPUMIN=500\nCPUMAX=4000"
r = make({"/etc/power-tune.conf": old}); c = run(r, "power-tune-helper", "apply"); ok("boot with the old file", (c, get(r, R + PL1), get(r, R + PL2), get(r, C + "/cpufreq/policy0/scaling_min_freq"), get(r, C + "/cpufreq/policy0/scaling_max_freq"), get(r, "/log"), get(r, "/etc/power-tune.conf") == old), ((0, ""), "15000000", "25000000", "500000", "4000000", "", True))
r = make({"/etc/power-tune.conf": old.replace("BOOT=0", "BOOT=1")}); run(r, "power-tune-helper", "apply"); ok("offsets at boot", get(r, "/nv.core"), "40")
r = make({"/etc/power-tune.conf": "CPUW=999\nEPP=x;y\nTURBO=\nJUNK\nFAN=on\nPRIME=nvidia"}); before = tree(r); c = run(r, "power-tune-helper", "apply"); ok("bad file does nothing", (c, tree(r) == before), ((0, ""), True))

# the user's side
r = make(); c = run(r, "power-tune", "set", "profile", "performance", "cpuw", "15", "power", "max"); ok("set", (c[0], "Applied." in c[1], get(r, "/log")), (0, True, "profile performance\nsudo\n[gpu:0]/GPUPowerMizerMode=1"))
r = make(); c = run(r, "power-tune", "set", "core", "50", inp="n\n"); ok("no means no", (c[0], get(r, "/log")), (1, ""))
r = make(); c = run(r, "power-tune", "preset", "gaming"); ok("gaming", (c[0], get(r, "/log")), (0, "profile performance\nsudo\npriority on"))
c = run(r, "power-tune", "preset", "gaming"); ok("gaming twice", (c[0], c[1]), (0, "Nothing to change.\n"))
r = make({"/etc/power-tune.conf": old}); run(r, "power-tune-helper", "apply"); c = run(r, "power-tune", "reset"); ok("reset", (c[0], conf(r), get(r, R + PL1), get(r, C + "/cpufreq/policy0/scaling_max_freq")), (0, ["LIMIT=57"], "51000000", "4900000"))
c = run(r, "power-tune", "reset"); ok("reset twice", c, (0, "Nothing to change.\n"))
r = make({"/etc/power-tune.conf": "EPP=power"}); run(r, "power-tune", "set", "profile", "performance"); ok("energy preference survives a power mode change", get(r, C + "/cpufreq/policy0/energy_performance_preference"), "power")
r = make(); os.remove(r + "/usr/local/sbin/power-tune-helper"); c = run(r, "power-tune", "set", "cpuw", "15"); ok("not installed", (c[0], "install.sh" in c[1]), (1, True))
for missing in (F, "/sys/module/thinkpad_acpi/parameters/fan_control", M + PL1, R + PL1): r = make({missing: None}); ok(f"status without {missing}", run(r, "power-tune", "status")[0], 0)
r = make(); c = run(r, "power-tune", "status", FAKE_NVML_NODRIVER="1"); ok("status without driver", c[0], 0)
Z = "/sys/class/thermal/thermal_zone"
r = make({Z + "0/type": "acpitz", Z + "0/temp": "49000", Z + "7/type": "SEN2", Z + "7/temp": "53050"}); ok("board temperature", "Board 53 C" in run(r, "power-tune", "status")[1], True)
q = subprocess.Popen([rel + "power-tune", "log"], env=env(r), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True); time.sleep(2.5)
open(r + M + PL1, "w").write("25000000\n"); open(r + Z + "7/temp", "w").write("50050\n"); time.sleep(2); q.send_signal(2); out = q.communicate()[0]
d = r + "/home/.local/share/power-tune/logs/"; rows = [l.split(",") for l in open(d + os.listdir(d)[0]).read().splitlines()]
ok("log", (rows[1][1:4], rows[-1][1:4], len({len(x) for x in rows}), 4 <= len(rows) - 1 <= 6, "5 W -> 25 W   SEN2 50 C" in out), (["5", "51", "53"], ["25", "51", "50"], 1, True, True))
ok("log keeps an existing file", (run(r, "power-tune", "log", d + os.listdir(d)[0])[0]), 1)
print(run(make(), "power-tune", "status")[1])

# the terminal UI, driven by keys
def tm(*a): return subprocess.run(["tmux", "-L", "powertune", *a], capture_output=True, text=True).stdout
def session(size, keys, files={}):
    r = make(files); s = r[-4:].replace("/", "_"); shots = []
    tm("new-session", "-d", "-s", s, "-x", str(size[0]), "-y", str(size[1]), "env", "-i", *[f"{k}={v}" for k, v in env(r).items()], "bash", "-c", f"{rel}power-tune tui; echo EXIT $?; sleep 60")
    def settle():
        last, same = None, 0
        for _ in range(60):
            time.sleep(0.15); t = tm("capture-pane", "-p", "-t", s); same = same + 1 if t == last and ("Up/Down" in t or "EXIT" in t) else 0; last = t
            if same >= 4: break
        return last
    shots.append(settle())
    for k in keys: tm("send-keys", "-t", s, *k.split()); shots.append(settle())
    tm("kill-session", "-t", s); return r, shots
r, s = session((110, 40), ["Left Left Left", "Enter", "p", "Enter", "n", "Enter", "y", "q"]); print(s[1])
ok("TUI", (get(r, R + PL1), "Applied." in s[2], "Preset gaming" in s[3], "[y/N]" in s[4], "Not applied" in s[5], "Applied." in s[7], "EXIT 0" in s[8], get(r, "/log")), ("48000000", True, True, True, True, True, True, "sudo\nprofile performance\nsudo\npriority on"))
r, s = session((80, 24), ["Up", "Right", "Enter", "y", "u", "r", "y", "C-c"]); print(s[1])
ok("small TUI", ("> Which GPU draws" in s[1], "q quit" in s[1], "[y/N]" in s[3], "prime on-demand" in get(r, "/log"), "EXIT 130" in s[8]), (True,) * 5)
tm("kill-server"); shutil.rmtree(W); print(f"{n} checks, {bad} wrong"); sys.exit(bool(bad))
