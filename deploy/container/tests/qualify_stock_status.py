"""Keep stock status polling available after one join without retaining an API key."""
import json
from pathlib import Path
import runpy
import struct
import subprocess
import sys

from qualify_ssh import ENV, HOME, check, provision_server


def main():
    nebius = sys.argv[1:] == ['--nebius']
    instance = 'computeinstance-fixture' if nebius else 42
    model = runpy.run_path('/usr/local/lib/m8s/vast_provision.py')['QWEN38_MODEL_REF']
    config = json.dumps(dict(schema='m8s.token-join/v0', instance_id=instance,
                             image_sha256='a' * 64, mesh_id='b' * 32,
                             model=model, lifetime_seconds=3)).encode('ascii')
    token = b'synthetic-invalid-invite'
    frame = (b'M8S-TOKEN-JOIN-V0\n' + struct.pack('>I', len(config)) + config
             + struct.pack('>I', len(token)) + token)
    with provision_server(stock=True, test_refusals=True, nebius=nebius) as (server, args):
        def ssh(command, data=b''):
            result = subprocess.run([*args[:-1], command], input=data, env=ENV,
                                    capture_output=True, timeout=10)
            check(token not in result.stdout + result.stderr)
            return result

        def status(phase):
            result = ssh('status-v0')
            check(result.returncode == 0 and json.loads(result.stdout)['phase'] == phase)

        status('awaiting_join')
        check(b'CONTAINER_API_KEY=' not in Path(f'/proc/{server.pid}/environ').read_bytes())
        check(not (HOME / 'instance-api-key').exists())
        check(ssh('provision-v1').returncode == 1)
        check(not (HOME / 'provision-consumed').exists())
        # No model binary in this container. A validated join must reach the
        # supervised startup failure, erase its token and report stopped.
        check(ssh('join-v0', frame).returncode == 1)
        status('stopped')
        marker = (HOME / 'provision-consumed').stat()
        check(ssh('join-v0', frame).returncode == 1)
        check((HOME / 'provision-consumed').stat().st_ino == marker.st_ino)
        check(not (HOME / 'join-token').exists())
    print('PASS: stock status survives a single join, no provider key or reusable token')


if __name__ == '__main__':
    main()
