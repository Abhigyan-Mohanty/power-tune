# power-tune

CPU and GPU power, clocks and cooling for the ThinkPad T14 Gen 1 with an MX330. Replaces `gpu-settings` and `ThermalTune`, which both wrote the same CPU limits. Written in Rust.

- **Window:** "Power Tune" in the menu, or `power-tune`. Live graph on the left, settings on the right. Changed settings turn orange; **Apply** asks for the password once.
- **Terminal:** `power-tune tui`, `status`, `set NAME VALUE ...`, `preset NAME`, `reset`. `power-tune --help` lists every setting.
- **Install / update:** `~/.cargo/bin/cargo build --release && ./install.sh`. It copies the values from gpu-settings and removes the installed parts of both old programs (their source folders stay in backburner). Rerun it after editing `~/.local/bin/gpu-priority` too, because root uses its own copy.
- **Log:** `power-tune log` writes a CSV row a second to `~/.local/share/power-tune/logs` until Ctrl+C, and prints a line whenever the firmware moves its cap. No password needed.
- **Board (SEN2):** a slow sensor on the board. The firmware's cap seems to follow it (seen once: back to 25 W as it fell from 53 to 50 C).
- **Remove:** `./install.sh remove`, then reboot. This also removes the permanent GPU temperature limit.

| Setting | Lasts |
|---|---|
| CPU power (sustained, burst, burst time), clocks, turbo, energy preference, firmware's cap | kept: put back at boot and after sleep |
| GPU temperature limit | kept; takes effect after a reboot |
| GPU core / memory offset | until reboot, or kept with "Keep offsets at boot" |
| GPU priority mode, fan level | until reboot |
| GPU power mode | until logout |
| Laptop power mode, which GPU draws | kept by the system |

Presets: `gaming`, `cool`, `balanced`, `quiet`, `stock`, plus your own (`~/.config/power-tune/presets`).

- **Several caps, the lowest wins:** your power limit, the firmware's own (25 W in performance mode, often 5 W otherwise), and priority mode's 70% clock cap. The "Now" panel shows what is in force. "Also set firmware's cap" writes your limit over the firmware's.
- **Why 87 C is the highest GPU limit:** it is what Lenovo's firmware asks for. The driver misses it at boot and uses 57, so a hook sets it before the driver loads. Load tested only to 75.
- **Overclock froze the desktop:** hold the power button and start again; offsets are off after a reboot. If they were kept at boot, press Ctrl+Alt+F3, log in, run `sudo systemctl disable power-tune`, then reboot.
- **Left out of the merge:** locking GPU clocks and the driver's own target temperature (this GPU answers "Not Supported"), Coolbits (offsets no longer need it), max/min performance % (the same thing as the clock limits), persistence mode and runtime power management (no use while the MX330 draws the desktop), `thermald` (it left the CPU held at 5 W here), and the GTA page (its `gta-tune` and `thermlog` programs are not on this computer).
- **Safety:** one small root program (`power-tune-helper`) does all privileged writes and checks every value before writing any.
- **Tests:** `cargo test`, and `tests/fake.py`, which runs everything on fake machines.
- **Files:** `/etc/power-tune.conf`, `/etc/modprobe.d/mx330-limit.conf`, `/usr/local/sbin/{mx330-set-limit,power-tune-helper,power-tune-gpu-priority}`, `power-tune.service`. The limit hook needs `acpi-call-dkms`.
