#!/usr/bin/env python3
"""Run retry fault injection in a new bucket; delete only the bucket created here."""
import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import uuid


def stop_server(process):
    process.terminate()
    try:
        process.wait(timeout=10)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()


def run(args, env, endpoint):
    bucket = "blob-retry-" + uuid.uuid4().hex
    env["BLOB_TEST_S3_BUCKET"] = bucket

    def aws(*parts):
        command = [*args.aws_cli, "--output", "json", "--cli-connect-timeout", "2",
                   "--cli-read-timeout", "30"]
        if endpoint:
            command += ["--endpoint-url", endpoint]
        result = subprocess.run(command + ["s3api", *parts], env=env,
                                capture_output=True, text=True, timeout=60)
        if result.returncode:
            raise RuntimeError(f"S3 {parts[0]} failed; status {result.returncode}")
        return json.loads(result.stdout) if result.stdout.strip() else {}

    if args.provider == "local":
        for attempt in range(30):
            try:
                aws("list-buckets")
                break
            except RuntimeError:
                if attempt == 29:
                    raise
                time.sleep(0.2)

    cleanup_record = args.trace_dir / ".bucket-cleanup.json"
    fd = os.open(cleanup_record, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
    with os.fdopen(fd, "w") as output:
        json.dump({"provider": args.provider, "bucket": bucket,
                   "region": env["AWS_DEFAULT_REGION"]}, output)
    created = False
    started = time.monotonic()
    try:
        options = ["create-bucket", "--bucket", bucket]
        if args.provider == "aws" and args.region != "us-east-1":
            options += ["--create-bucket-configuration", f"LocationConstraint={args.region}"]
        aws(*options)
        created = True
        if args.provider == "aws":
            aws("put-public-access-block", "--bucket", bucket,
                "--public-access-block-configuration",
                "BlockPublicAcls=true,IgnorePublicAcls=true,BlockPublicPolicy=true,RestrictPublicBuckets=true")
        subprocess.run([str(args.binary), str(args.trace_dir.resolve())], env=env,
                       check=True, timeout=300)
        if args.local_acceptance:
            subprocess.run(["cargo", "test", "-p", "blob-backend", "--locked", "tests::s3", "--", "--ignored"],
                           env=env, check=True, timeout=1200)
            subprocess.run([sys.executable, "demo/e2e.py"], env=env, check=True, timeout=300)
    finally:
        if created:
            while True:
                objects = aws("list-objects-v2", "--bucket", bucket).get("Contents", [])
                if not objects:
                    break
                payload = {"Objects": [{"Key": item["Key"]} for item in objects[:100]], "Quiet": True}
                result = aws("delete-objects", "--bucket", bucket, "--delete", json.dumps(payload))
                if result.get("Errors"):
                    raise RuntimeError("Disposable bucket cleanup reported object deletion errors")
            aws("delete-bucket", "--bucket", bucket)
            cleanup_record.unlink()
            print(f"Removed disposable {args.provider} bucket.", flush=True)
    report = {"provider": args.provider, "scenarios": 8, "result": "pass",
              "disposable_bucket_removed": True, "elapsed_seconds": round(time.monotonic() - started, 2)}
    (args.trace_dir / "result.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--provider", choices=("aws", "r2", "local"), required=True)
    parser.add_argument("--aws-cli", default="aws", help="AWS CLI v1 or v2 executable")
    parser.add_argument("--profile")
    parser.add_argument("--region", default="us-east-1")
    parser.add_argument("--endpoint")
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--trace-dir", type=Path, required=True)
    parser.add_argument("--server-binary", type=Path, help="MinIO executable; required for local")
    parser.add_argument("--rustfs", action="store_true", help="Use RustFS for the local server")
    parser.add_argument("--local-acceptance", action="store_true",
                        help="Also run backend conformance and CLI/MCP against this local server")
    args = parser.parse_args()
    if args.provider != "local" and (args.local_acceptance or args.rustfs):
        parser.error("Local server options require --provider local")
    if args.profile is not None and not args.profile:
        parser.error("profile must not be empty")
    executable = shutil.which(args.aws_cli)
    if not executable:
        parser.error("AWS CLI executable was not found")
    args.aws_cli = [executable]
    # pip installs a .cmd shim on Windows. Pass JSON directly to Python
    # instead of letting cmd.exe reinterpret cleanup arguments.
    if os.name == "nt" and executable.lower().endswith(".cmd"):
        args.aws_cli = [sys.executable, str(Path(executable).with_suffix(""))]
    args.binary = args.binary.resolve(strict=True)
    args.trace_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    if args.profile:
        for key in ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY", "AWS_SESSION_TOKEN"):
            env.pop(key, None)
        env["AWS_PROFILE"] = args.profile
    env["AWS_DEFAULT_REGION"] = "auto" if args.provider == "r2" else args.region
    env["AWS_REGION"] = env["AWS_DEFAULT_REGION"]
    env["AWS_EC2_METADATA_DISABLED"] = "true"
    env.pop("AWS_ENDPOINT_URL_S3", None)
    env["AWS_PAGER"] = ""
    endpoint = args.endpoint or env.get("AWS_ENDPOINT_URL")
    if args.provider == "r2" and not endpoint:
        parser.error("R2 requires --endpoint or AWS_ENDPOINT_URL")
    with ExitStack() as stack:
        if args.provider == "local":
            if not args.server_binary:
                parser.error("local requires --server-binary")
            scratch = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="blob-retry-server-")))
            with socket.socket() as listener:
                listener.bind(("127.0.0.1", 0))
                port = listener.getsockname()[1]
            endpoint = f"http://127.0.0.1:{port}"
            for key in ("AWS_PROFILE", "AWS_DEFAULT_PROFILE", "AWS_SESSION_TOKEN"):
                env.pop(key, None)
            env.update(AWS_ACCESS_KEY_ID="blobtest", AWS_SECRET_ACCESS_KEY=uuid.uuid4().hex,
                       AWS_DEFAULT_REGION="us-east-1", AWS_REGION="us-east-1")
            server_env = env | {"MINIO_ROOT_USER": env["AWS_ACCESS_KEY_ID"],
                                "MINIO_ROOT_PASSWORD": env["AWS_SECRET_ACCESS_KEY"],
                                "MINIO_BROWSER": "off", "GOMAXPROCS": "1", "GOMEMLIMIT": "256MiB"}
            log = stack.enter_context((scratch / "server.log").open("w"))
            binary = str(args.server_binary.resolve(strict=True))
            address = f"127.0.0.1:{port}"
            if args.rustfs:
                server_env.update(RUSTFS_ACCESS_KEY=env["AWS_ACCESS_KEY_ID"],
                                  RUSTFS_SECRET_KEY=env["AWS_SECRET_ACCESS_KEY"],
                                  RUSTFS_CONSOLE_ENABLE="false", RUSTFS_ADDRESS=address)
                (scratch / "store").mkdir()
                command = [binary, "server", "store"]
            else:
                command = [binary, "server", str(scratch / "store"), "--address", address,
                           "--console-address", "127.0.0.1:0"]
            process = subprocess.Popen(command, cwd=scratch, env=server_env,
                                       stdout=log, stderr=subprocess.STDOUT)
            stack.callback(stop_server, process)
            time.sleep(0.5)
            if process.poll() is not None:
                raise RuntimeError(f"Local server exited during startup ({process.returncode})")
        if endpoint:
            env["AWS_ENDPOINT_URL"] = endpoint
        else:
            env.pop("AWS_ENDPOINT_URL", None)
        run(args, env, endpoint)


if __name__ == "__main__":
    main()
