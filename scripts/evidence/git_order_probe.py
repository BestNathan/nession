"""One fixed Git experiment in the broker-owned work tree, never runner commands."""
import json
import pathlib
import socket
import selectors
import subprocess
import time
from contextlib import contextmanager

# Git's clean filter is a one-shot rendezvous in a newly initialized repository.
# It copies the input unchanged. A failed observer cannot strand a Git worker.
FIXTURE = r"""
import json, os, pathlib, re, subprocess, sys, time
root = pathlib.Path(sys.argv[1])
assert root.parent == pathlib.Path(sys.argv[4]) and re.fullmatch(r'issue-session-[a-f0-9]{16}', root.name)
assert not root.is_symlink() and root.stat().st_uid == os.getuid()
work = root / 'work'
assert work.resolve() == root.resolve() / "work" and (root / 'owner').read_text() == sys.argv[2]
os.chdir(work)
def git(*args):
    return subprocess.check_output(['git', *args], timeout=5).decode().splitlines()
op = sys.argv[3]
if op == 'init':
    assert not list(work.iterdir())
    git('init', '-q')
    pathlib.Path('probe.txt').write_text('fixed probe\n')
    # Keep the attributes stable across snapshot and mutation.
    pathlib.Path('.git/info/attributes').write_text('probe.txt filter=proof\n')
    git('config', 'filter.proof.required', 'true')
    git('config', 'filter.proof.clean',
        'if test -e ../armed; then touch ../blocked; i=0; '
        'while ! test -e ../release; do i=$((i+1)); test "$i" -lt 300 || exit 1; '
        'sleep 0.02; done; fi; cat')
elif op == 'arm':
    (root/'armed').touch(exist_ok=False)
elif op == 'blocked':
    deadline = time.monotonic()+5
    while not (root/'blocked').exists():
        if time.monotonic() >= deadline: raise TimeoutError('git barrier')
        time.sleep(.01)
    assert not (root/'release').exists()
elif op == 'release':
    (root/'release').touch()
elif op == 'index':
    assert pathlib.Path('probe.txt').read_bytes() == b'fixed probe\n'
    print(json.dumps(git('ls-files', '--cached')))
else:
    raise ValueError('unsupported probe')
"""


@contextmanager
def peer_endpoint(lease):
    # The port forward is pinned to the attested Agent, never an input URL.
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    agent = lease.pods["agent"][0]
    process = subprocess.Popen(["kubectl", "port-forward", "-n", "nession", "pod/"+agent,
                                f"{port}:19090", "--address", "127.0.0.1"],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 10
        while process.poll() is None and time.monotonic() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=.3):
                    break
            except ConnectionRefusedError:
                time.sleep(.1)
        else:
            raise TimeoutError("isolated Agent endpoint unavailable")
        yield port
    finally:
        process.terminate()
        process.wait(timeout=5)


def observe(lease):
    if not __debug__ or (lease.issue, lease.criterion, lease.environment) != (974, "SC-04", "staging-02"):
        raise ValueError("unregistered observation")
    lease.live()

    def fixture(op):
        if op in ("init", "arm"):
            lease.live()
        data = lease.execute(["python3","-I","-c",FIXTURE,lease.root,lease.attempt_id,op,'/tmp'], timeout=12)
        return json.loads(data) if op == "index" else True

    with peer_endpoint(lease) as port:
        lease.live()
        # Only the operator-side process authenticates. The fixed peer client
        # never forwards the isolated Agent credential in its output.
        peer = lease.execute(["sh","-c",
            'if [ -n "$AGENT_TOKEN" ]; then printf %s "$AGENT_TOKEN"; '
            'else cat "${NESSON_CONFIG_DIR:-/etc/nession}/agent-config.token"; fi']).decode().strip()
        if not peer:
            raise ValueError("missing slot identity")
        script = pathlib.Path(__file__).resolve().with_name("git-order-probe.mjs")
        config = dict(agent=lease.agent, name=lease.name, instance=lease.instance,
                      workspace=lease.workspace, serverPort=lease.port, serverToken=lease.token,
                      peerPort=port, peerToken=peer)
        fixture("init")
        with selectors.DefaultSelector() as ready, subprocess.Popen(
                ["node", str(script)], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, text=True) as probe:
            ready.register(probe.stdout, selectors.EVENT_READ)

            def receive():
                if not ready.select(15):
                    raise TimeoutError("probe deadline exceeded")
                return json.loads(probe.stdout.readline(4096))

            try:
                probe.stdin.write(json.dumps(config)+"\n")
                probe.stdin.flush()
                for action in ("index","index","arm","blocked","index","release","index"):
                    if receive() != {"operation":action}:
                        raise ValueError("unexpected Git Case step")
                    probe.stdin.write(json.dumps(fixture(action))+"\n")
                    probe.stdin.flush()
                result = receive()
                probe.stdin.close()
                if probe.wait(timeout=5) or probe.stdout.read():
                    raise RuntimeError("incomplete Git Case")
                return result["proof"]
            finally:
                if probe.poll() is None:
                    probe.kill()
                    probe.wait()
                    fixture("release")


def test_barrier():
    """Real, disposable Git index. No cluster access, network or Session."""
    import tempfile
    import secrets
    import uuid
    owner = str(uuid.uuid4())
    with tempfile.TemporaryDirectory() as parent:
        root = pathlib.Path(parent) / ("issue-session-" + secrets.token_hex(8))
        root.mkdir(mode=0o700)
        (root/"work").mkdir()
        (root/"owner").write_text(owner)

        def step(op, attempt=owner):
            return subprocess.check_output(["python3","-I","-c",FIXTURE,str(root),attempt,op,str(root.parent)],
                                           stderr=subprocess.DEVNULL,timeout=12)
        try:
            step("init","foreign")
        except subprocess.CalledProcessError:
            pass
        else:
            raise AssertionError("foreign root accepted")
        step("init")
        step("arm")
        with subprocess.Popen(["git","add","--","probe.txt"],cwd=root/"work") as writer:
            try:
                step("blocked")
                assert writer.poll() is None and json.loads(step("index")) == []
            finally:
                step("release")
            assert writer.wait(timeout=6) == 0
        assert json.loads(step("index")) == ["probe.txt"]
