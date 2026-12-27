#!/usr/bin/env python3
import sys
import os
import glob
import subprocess
import re
import json

def find_file(patterns):
    for pattern in patterns:
        matches = glob.glob(pattern, recursive=True)
        if matches:
            matches.sort()
            return matches[0]
    return None

def resolve_device_type(explicit_device_type, requested_device_type, env):
    if explicit_device_type and requested_device_type.upper() != "AUTO":
        return requested_device_type
    if env.get("BENCHHUB_FORCE_IGPU") == "1":
        return "CPU"
    nv_offload = env.get("__NV_PRIME_RENDER_OFFLOAD", "0")
    if nv_offload == "1":
        return "OPTIX"
    return "CPU"


def build_blender_search_patterns(search_dirs, homes, blender_version=None):
    patterns = []
    if blender_version:
        ver = blender_version.strip()
        for d in search_dirs:
            patterns.append(os.path.join(d, f"blender-{ver}*/blender"))
            patterns.append(os.path.join(d, f"blender-versions/{ver}*/blender"))
            patterns.append(os.path.join(d, f"blender-versions/*/*{ver}*/blender"))
            patterns.append(os.path.join(d, f"*/*{ver}*/blender"))
        for h in homes:
            patterns.append(
                os.path.join(
                    h, f".cache/blender-benchmark-launcher/blender-versions/*{ver}*/**/blender"
                )
            )
            patterns.append(
                os.path.join(
                    h, f".cache/blender-benchmark-launcher/blender-versions/*/*{ver}*/blender"
                )
            )
            patterns.append(
                os.path.join(
                    h, f".local/share/benchhub/runners/blender/{ver}*/**/blender"
                )
            )

    patterns.extend([os.path.join(d, "blender") for d in search_dirs])
    patterns.extend([os.path.join(d, "blender-*/blender") for d in search_dirs])
    patterns.extend([os.path.join(d, "*/*/blender") for d in search_dirs])
    for h in homes:
        patterns.append(os.path.join(h, ".cache/blender-benchmark-launcher/blender-versions/*/*/blender"))
        patterns.append(os.path.join(h, ".local/share/benchhub/runners/blender/*/*/blender"))
    return patterns


def parse_benchmark_args(args, env):
    scene_name = "monster"
    device_type = "CPU"
    explicit_device_type = False
    blender_version = None
    threads = None

    i = 0
    while i < len(args):
        arg = args[i]
        if arg in ["monster", "junkshop", "classroom"]:
            scene_name = arg
        elif arg == "--device-type" and i + 1 < len(args):
            device_type = args[i + 1]
            explicit_device_type = True
            i += 1
        elif arg == "--blender-version" and i + 1 < len(args):
            blender_version = args[i + 1]
            i += 1
        elif arg == "--threads" and i + 1 < len(args):
            threads = args[i + 1]
            i += 1
        i += 1

    final_device = resolve_device_type(explicit_device_type, device_type, env)
    return scene_name, final_device, blender_version, threads


def download_scene(scene_name, blender_version, search_dirs):
    """Downloads a scene that was not part of the installation using the original launcher."""
    launcher = find_file([os.path.join(d, "benchmark-launcher-cli-orig") for d in search_dirs])
    if not launcher or not blender_version:
        return
    print(f"[BenchHub Blender] Downloading scene '{scene_name}'...")
    sys.stdout.flush()
    subprocess.run(
        [launcher, "scenes", "download", scene_name, "--blender-version", blender_version],
        check=False,
    )


def main():
    args = sys.argv[1:]

    # If the command is not 'benchmark', forward to the original Go binary if present
    if not args or args[0] != "benchmark":
        orig_bin = os.path.join(os.path.dirname(os.path.abspath(__file__)), "benchmark-launcher-cli-orig")
        if os.path.isfile(orig_bin):
            os.execv(orig_bin, [orig_bin] + args)
        else:
            print(f"Unknown command: {args}", file=sys.stderr)
            sys.exit(1)

    homes = []
    if os.environ.get("SNAP_REAL_HOME"):
        homes.append(os.environ.get("SNAP_REAL_HOME"))
    if os.environ.get("HOME"):
        homes.append(os.environ.get("HOME"))
    if os.environ.get("USER"):
        homes.append(f"/home/{os.environ.get('USER')}")
    seen = set()
    homes = [h for h in homes if h and not (h in seen or seen.add(h))]

    cwd = os.getcwd()
    script_dir = os.path.dirname(os.path.abspath(__file__))

    scene_name, device_type, blender_version, threads = parse_benchmark_args(args, os.environ)

    # 1. Locate Blender executable
    search_dirs = [cwd, script_dir]
    blender_patterns = build_blender_search_patterns(search_dirs, homes, blender_version)

    blender_bin = find_file(blender_patterns)
    if not blender_bin:
        import shutil
        blender_bin = shutil.which("blender")

    if not blender_bin or not os.path.isfile(blender_bin):
        print("ERROR: Blender executable could not be found.", file=sys.stderr)
        sys.exit(1)

    # 2. Locate scene file
    scene_patterns = [
        os.path.join(d, f"{scene_name}/main.blend") for d in search_dirs
    ] + [
        os.path.join(d, f"scenes/*/{scene_name}/main.blend") for d in search_dirs
    ]
    for h in homes:
        scene_patterns.append(os.path.join(h, f".cache/blender-benchmark-launcher/scenes/*/{scene_name}/main.blend"))
        scene_patterns.append(os.path.join(h, f".local/share/benchhub/runners/blender/*/*/{scene_name}/main.blend"))

    scene_blend = find_file(scene_patterns)
    if not scene_blend:
        download_scene(scene_name, blender_version, search_dirs)
        scene_blend = find_file(scene_patterns)
    if not scene_blend or not os.path.isfile(scene_blend):
        print(f"ERROR: Blender scene '{scene_name}' could not be found.", file=sys.stderr)
        sys.exit(1)

    # 3. Locate benchmark script
    script_patterns = [
        os.path.join(d, "main.py") for d in search_dirs
    ] + [
        os.path.join(d, "blender_benchmark_script*/main.py") for d in search_dirs
    ] + [
        os.path.join(d, "benchmark-scripts/*/*/main.py") for d in search_dirs
    ]
    for h in homes:
        script_patterns.append(os.path.join(h, ".cache/blender-benchmark-launcher/benchmark-scripts/*/*/main.py"))
        script_patterns.append(os.path.join(h, ".local/share/benchhub/runners/blender/*/*/main.py"))

    script_main = find_file(script_patterns)
    if not script_main or not os.path.isfile(script_main):
        print("ERROR: Blender benchmark script (main.py) could not be found.", file=sys.stderr)
        sys.exit(1)

    cmd = [
        blender_bin,
        "--background",
        "--factory-startup",
        "-noaudio",
        "--debug-cycles",
        "--enable-autoexec",
        "--engine", "CYCLES",
        *(["--threads", threads] if threads else []),
        scene_blend,
        "--python", script_main,
        "--log", "render",
        "--",
        "--device-type", device_type
    ]

    print(f"[BenchHub Blender] Executable: {blender_bin}")
    print(f"[BenchHub Blender] Scene: {scene_blend}")
    print(f"[BenchHub Blender] Device Type: {device_type}")
    sys.stdout.flush()

    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        errors="replace",
        bufsize=1
    )

    rendered_samples = None
    time_for_samples = None
    avg_time_per_sample = None
    render_time_no_sync = None
    peak_mem = None
    device_missing = False

    re_samples = re.compile(r"Rendered\s+(\d+)\s+samples\s+in\s+([0-9.]+)\s+seconds")
    re_avg = re.compile(r"Average\s+time\s+per\s+sample:\s+([0-9.]+)\s+seconds")
    re_no_sync = re.compile(r"Render\s+time\s+\(without\s+synchronization\):\s+([0-9.]+)")
    re_mem = re.compile(r"Peak:([0-9.]+[KM]?)")

    for line in iter(proc.stdout.readline, ''):
        print(line, end='')
        sys.stdout.flush()

        if "No matching device of type" in line:
            device_missing = True

        m = re_samples.search(line)
        if m:
            rendered_samples = int(m.group(1))
            time_for_samples = float(m.group(2))

        m = re_avg.search(line)
        if m:
            avg_time_per_sample = float(m.group(1))

        m = re_no_sync.search(line)
        if m:
            render_time_no_sync = float(m.group(1))

        m = re_mem.search(line)
        if m:
            peak_mem = m.group(1)

    proc.stdout.close()
    return_code = proc.wait()

    if return_code != 0:
        print(f"[BenchHub Blender] Blender exited with code {return_code}", file=sys.stderr)
        sys.exit(return_code)

    spm = None
    if rendered_samples and time_for_samples and time_for_samples > 0:
        spm = (rendered_samples / time_for_samples) * 60.0
    elif avg_time_per_sample and avg_time_per_sample > 0:
        spm = 60.0 / avg_time_per_sample

    if spm is not None:
        result = [
            {
                "stats": {
                    "samples_per_minute": spm,
                    "number_of_samples": rendered_samples,
                    "time_for_samples": time_for_samples,
                    "render_time_no_sync": render_time_no_sync,
                    "peak_memory": peak_mem
                }
            }
        ]
        print(json.dumps(result, indent=2))
        sys.stdout.flush()
    else:
        # Blender exits with 0 even when its Python script failed, e.g. for a missing device type.
        if device_missing:
            message = f"This system has no usable {device_type} device. Choose another render device."
        else:
            message = "Blender finished without reporting a render result."
        print(f"[BenchHub Blender] ERROR: {message}", file=sys.stderr)
        sys.exit(1)

if __name__ == "__main__":
    main()
