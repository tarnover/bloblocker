"""Negative controls for the actual Windows traces. Run after positive replay."""
from pathlib import Path
import subprocess
import sys
import tempfile


def reject(script, model, source, event):
    lines = source.read_text().splitlines()
    del lines[next(i for i, line in enumerate(lines) if f'action |-> "{event}"' in line)]
    with tempfile.TemporaryDirectory() as directory:
        damaged = Path(directory) / "damaged.log"
        damaged.write_text("\n".join(lines) + "\n")
        result = subprocess.run(["sh", script, f"formal/conditional-write/{model}Trace.tla",
                                 str(damaged)], capture_output=True, text=True)
        if result.returncode != 1 or "cannot take event" not in result.stdout:
            raise RuntimeError(f"Expected rejection of {source.name} missing {event}")
        print(f"Rejected {source.name} missing {event}")


if __name__ == "__main__":
    script, folder = sys.argv[1], Path(sys.argv[2])
    reject(script, "ConditionalWrite", folder / "local/schedule-0.log", "Upload")
    for backend in ("minio", "rustfs"):
        reject(script, "ConditionalWrite", folder / backend / "lost-reply.log", "Retry")
