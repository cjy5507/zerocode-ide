"""The Computer Use helper answers one caller: the window, signed with the
helper's own certificate and hardened. Held on the helper's own gate (CallerGate.swift) with
real signatures over a real socket: two throwaway identities, which this Mac
trusts no more than another Mac trusts ours, in a keychain and a keychain list
of the test's own."""
import os
import pathlib
import plistlib
import shutil
import signal
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[3]
GATE = ROOT / ('crates/zerocode-shell/native/computer-use-macos/Sources/'
               'ZeroCodeComputerUseMacOSCore/CallerGate.swift')
WINDOW = 'dev.zerocode.app'
HELPER = 'dev.zerocode.app.computer-use'
ADHOC = '-'

# Asks the gate about every caller, as the helper's `handleConnection` does. The
# gate is made when a line comes on stdin.
LISTENER = '''
import Darwin
_ = readLine()
let callers = CallerGate()
let listening = socket(AF_UNIX, SOCK_STREAM, 0)
var address = sockaddr_un()
address.sun_family = sa_family_t(AF_UNIX)
_ = withUnsafeMutableBytes(of: &address.sun_path) {
    strlcpy($0.baseAddress!.assumingMemoryBound(to: CChar.self), CommandLine.arguments[1], $0.count)
}
let bound = withUnsafePointer(to: &address) {
    $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(listening, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
}
guard bound == 0, listen(listening, 8) == 0 else { exit(1) }
setvbuf(stdout, nil, _IOLBF, 0)
print("listening")
while true {
    let caller = accept(listening, nil, nil)
    print(callers.admits(caller) ? "in" : "out")
    close(caller)
}
'''

# Says that it runs, connects when a line comes on stdin, and stays until the
# listener hangs up. The connection is close-on-exec like each of the window's;
# the other socket it holds is not. When a second program is named, neither is:
# this one becomes that program, which finds the connection open, makes a
# close-on-exec copy of it and closes its stdout.
CALLER = '''
#include <fcntl.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/un.h>
#include <unistd.h>
int main(int argc, char **argv) {
  char line;
  struct sockaddr_un to = {.sun_family = AF_UNIX};
  if (argc < 2) return fcntl(3, F_DUPFD_CLOEXEC, 0) < 0 || close(1) || pause();
  strlcpy(to.sun_path, argv[1], sizeof to.sun_path);
  write(1, "up\\n", 3);
  read(0, &line, 1);
  int s = socket(AF_UNIX, SOCK_STREAM, 0);
  socket(AF_UNIX, SOCK_STREAM, 0);
  if (argc < 3) fcntl(s, F_SETFD, FD_CLOEXEC);
  if (connect(s, (struct sockaddr *)&to, sizeof to)) return 1;
  if (argc > 2) return execl(argv[2], argv[2], (char *)0);
  return (int)read(s, &line, 1);
}
'''


def run(*argv, **more):
    return subprocess.run([str(a) for a in argv], check=True, capture_output=True, text=True, timeout=120, **more)


class HelperCallers(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.root = pathlib.Path(tempfile.mkdtemp())
        cls.addClassCleanup(shutil.rmtree, cls.root, ignore_errors=True)
        # `security` and `codesign` read their keychain list from this home.
        (cls.root / 'home/Library/Preferences').mkdir(parents=True)
        cls.env = dict(os.environ, HOME=str(cls.root / 'home'), CFFIXED_USER_HOME=str(cls.root / 'home'))
        lists = run('security', 'list-keychains').stdout
        cls.keychain = cls.root / 'callers.keychain-db'
        run('security', 'create-keychain', '-p', 'test', cls.keychain, env=cls.env)
        run('security', 'unlock-keychain', '-p', 'test', cls.keychain, env=cls.env)
        run('security', 'list-keychains', '-d', 'user', '-s', cls.keychain, env=cls.env)
        cls.ours, cls.another = cls.identity('ours'), cls.identity('another')
        run('security', 'set-key-partition-list', '-S', 'apple-tool:,apple:', '-s', '-k', 'test', cls.keychain, env=cls.env)
        assert run('security', 'list-keychains').stdout == lists, "the person's keychain list was changed"
        (cls.root / 'main.swift').write_text(LISTENER)
        (cls.root / 'caller.c').write_text(CALLER)
        run('xcrun', 'swiftc', '-swift-version', '6', '-o', cls.root / 'listener', GATE, cls.root / 'main.swift')
        run('xcrun', 'clang', '-o', cls.root / 'caller', cls.root / 'caller.c')

    @classmethod
    def identity(cls, name):
        """A self-signed code signing certificate: its SHA-1, which `codesign --sign` takes."""
        conf, key, cert, both = (cls.root / f'{name}.{end}' for end in ('cnf', 'key', 'crt', 'p12'))
        conf.write_text(f'[req]\ndistinguished_name=subject\nx509_extensions=signing\nprompt=no\n[subject]\nCN={name}\n'
                        '[signing]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\n'
                        'extendedKeyUsage=critical,codeSigning\n')
        openssl = '/usr/bin/openssl'  # its PKCS#12 is the one `security import` reads
        run(openssl, 'req', '-new', '-newkey', 'rsa:2048', '-nodes', '-x509', '-sha256', '-days', '2',
            '-config', conf, '-keyout', key, '-out', cert)
        run(openssl, 'pkcs12', '-export', '-inkey', key, '-in', cert, '-name', name, '-passout', 'pass:x', '-out', both)
        run('security', 'import', both, '-k', cls.keychain, '-P', 'x', '-T', '/usr/bin/codesign', env=cls.env)
        said = run(openssl, 'x509', '-in', cert, '-noout', '-fingerprint', '-sha1').stdout
        return said.strip().split('=')[1].replace(':', '')

    def sign(self, path, identity, identifier, options=('--options', 'runtime')):
        run('codesign', '--force', *options, '--sign', identity, '--timestamp=none', '--identifier', identifier, path, env=self.env)
        return path

    def copy(self, name, identity=None, identifier=None, **more):
        path = pathlib.Path(tempfile.mkdtemp(dir=self.root)) / name
        shutil.copy(self.root / ('listener' if name == 'helper' else 'caller'), path)
        return self.sign(path, identity, identifier, **more) if identity else path

    def helper(self, identity, before_its_gate=lambda path: None, **more):
        """A listener signed as the helper; answers whether a started caller was let in."""
        path = self.copy('helper', identity, HELPER, **more)
        self.socket = path.parent / 's'
        self.listener = listener = subprocess.Popen([path, self.socket], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(listener.communicate)
        self.addCleanup(listener.kill)
        before_its_gate(path)
        print(file=listener.stdin, flush=True)
        self.assertEqual(listener.stdout.readline().strip(), 'listening')

        def says(caller):
            caller.communicate(b'\n', timeout=20)
            self.assertEqual(caller.returncode, 0, 'it was connected until the listener hung up')
            return listener.stdout.readline().strip()
        return says

    def start(self, *program):
        """A caller that runs and has not connected yet."""
        caller = subprocess.Popen([program[0], self.socket, *program[1:]], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.assertEqual(caller.stdout.readline(), b'up\n')
        return caller

    def test_only_the_window_with_the_helpers_own_certificate_is_let_in(self):
        says = self.helper(self.ours)
        for who, caller, want in [
                ('the window', self.copy('window', self.ours, WINDOW), 'in'),
                ('the name with another certificate', self.copy('zerocode-shell', self.another, WINDOW), 'out'),
                ('the name with no certificate', self.copy('zerocode-shell', ADHOC, WINDOW), 'out'),
                ('the certificate under another name', self.copy('zerocode-shell', self.ours, 'zo'), 'out'),
                ('a program as the linker left it', self.copy('zerocode-shell'), 'out'),
                ('the window without hardened runtime', self.copy('window', self.ours, WINDOW, options=()), 'out'),
                ('the window again', self.copy('window', self.ours, WINDOW), 'in')]:
            with self.subTest(who):
                self.assertEqual(says(self.start(caller)), want)

    def test_a_connection_the_window_did_not_open_is_not_let_in(self):
        self.helper(self.ours)
        window = self.copy('window', self.ours, WINDOW)
        # The helper looks once the caller has become the window and closes its stdout.
        self.listener.send_signal(signal.SIGSTOP)
        caller = self.start(self.copy('zerocode-shell'), window)
        self.addCleanup(caller.communicate)
        self.addCleanup(caller.kill)
        caller.stdin.write(b'\n')
        caller.stdin.flush()
        self.assertEqual(caller.stdout.read(), b'')
        self.assertIsNone(caller.poll(), 'it is the window now')
        self.listener.send_signal(signal.SIGCONT)
        self.assertEqual(self.listener.stdout.readline().strip(), 'out')

    def test_the_helpers_certificate_is_that_of_the_code_that_runs(self):
        # The same code twice, down to the requirement sealed with it: only the certificate differs.
        sealed = ('--options', 'runtime', '--requirements', f'=designated => identifier "{HELPER}" and certificate leaf = H"{self.ours}"')
        def code(path):
            return [line for line in subprocess.run(['codesign', '-dvvv', path], capture_output=True, text=True).stderr.splitlines()
                    if line.startswith('CDHash=')]
        def exchanged(path):
            other = self.copy('helper', self.another, HELPER, options=sealed)
            self.assertEqual(code(other), code(path))
            os.replace(other, path)
        says = self.helper(self.ours, exchanged, options=sealed)
        self.assertEqual(says(self.start(self.copy('zerocode-shell', self.another, WINDOW))), 'out')

    def test_a_helper_with_no_certificate_answers_nobody(self):
        says = self.helper(ADHOC)
        self.assertEqual(says(self.start(self.copy('window', self.ours, WINDOW))), 'out')
        self.assertEqual(says(self.start(self.copy('window', ADHOC, WINDOW))), 'out')

    def test_a_window_updated_while_it_runs_is_still_let_in(self):
        # An update renames the running app to `.old` and the next one deletes
        # that; the engine's copy keeps a second name of the executable
        # (code_sign_clone.rs), by which macOS still finds what runs.
        says = self.helper(self.ours)
        folder = pathlib.Path(tempfile.mkdtemp(dir=self.root))
        installed, old, kept = folder / 'Z.app', folder / 'Z.app.old', folder / 'kept.app.bundle'

        def install(version):
            staged = folder / 'new.app'
            (staged / 'Contents/MacOS').mkdir(parents=True)
            (staged / 'Contents/Info.plist').write_bytes(plistlib.dumps(
                {'CFBundleIdentifier': WINDOW, 'CFBundleExecutable': 'window', 'CFBundleVersion': version}))
            shutil.copy(self.root / 'caller', staged / 'Contents/MacOS/window')
            self.sign(staged, self.ours, WINDOW)
            shutil.rmtree(old, ignore_errors=True)
            if installed.exists():
                installed.rename(old)
            staged.rename(installed)
        install('1')
        shutil.copytree(installed, kept)
        (kept / 'Contents/MacOS/window').unlink()
        os.link(installed / 'Contents/MacOS/window', kept / 'Contents/MacOS/window')
        windows = [self.start(installed / 'Contents/MacOS/window') for _ in range(2)]
        install('2')
        self.assertEqual(says(windows[0]), 'in', 'updated once')
        install('3')
        self.assertEqual(says(windows[1]), 'in', 'updated twice')


if __name__ == '__main__':
    unittest.main()
