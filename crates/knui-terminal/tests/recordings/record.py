"""Records what a program writes to its terminal: record.py <file> <columns>x<rows> <step>... -- <command>...

A step is a number of seconds to wait, `size=<columns>x<rows>`, or keys, such as `jjj` or `\\x1b[A`. A digit
as a key is `\\x35`. Each size goes in the recording as `APC size=<columns>x<rows> ST`.

The git recordings are of a repository made for them, and the ones of Claude Code are of a server on this
computer that always answers the same:

    record.py git-log 100x30 0.8 ' ' 0.2 jjjj 0.2 /step 0.1 '\\r' 0.2 size=80x24 0.3 G 0.3 q 0.3 -- git log --graph --stat

Look at a recording before it goes in the repository: it must not have names, paths or anything else of the
one who made it. These had some, and have other text of the same length there.
"""

import fcntl, os, pty, re, select, signal, struct, sys, termios, time

# What programs wait for before they start.
ANSWERS = [
    (rb"\x1b\[0?c", b"\x1b[?6c"),
    (rb"\x1b\[>0?q", b"\x1bP>|ghostty 1.3.0\x1b\\"),
    (rb"\x1b\[\?2026\$p", b"\x1b[?2026;2$y"),
    (rb"\x1b\[>0?c", b"\x1b[>0;2600;1c"),
    (rb"\x1b\[\?u", b"\x1b[?0u"),
    (rb"\x1b\[5n", b"\x1b[0n"),
    (rb"\x1b\[6n", b"\x1b[1;1R"),
    (rb"\x1b\]11;\?(?:\x07|\x1b\\)", b"\x1b]11;rgb:1e1e/1e1e/2e2e\x1b\\"),
]


def resize(size):
    columns, rows = [int(number) for number in size.split("x")]
    recording.write(b"\x1b_size=%dx%d\x1b\\" % (columns, rows))
    fcntl.ioctl(terminal, termios.TIOCSWINSZ, struct.pack("HHHH", rows, columns, 0, 0))


def listen(seconds):
    end = time.monotonic() + seconds
    while (left := end - time.monotonic()) > 0:
        if not select.select([terminal], [], [], left)[0]:
            continue
        try:
            read = os.read(terminal, 65536)
        except OSError:
            return
        recording.write(read)
        for question, answer in ANSWERS:
            for _ in re.finditer(question, read):
                os.write(terminal, answer)


name, size, *steps = sys.argv[1:]
steps, command = steps[: steps.index("--")], steps[steps.index("--") + 1 :]
child, terminal = pty.fork()
if child == 0:
    time.sleep(0.2)
    os.execvp(command[0], command)
with open(name, "wb") as recording:
    resize(size)
    for step in steps:
        if step.replace(".", "").isdigit():
            listen(float(step))
        elif step.startswith("size="):
            resize(step.removeprefix("size="))
        else:
            os.write(terminal, step.encode().decode("unicode_escape").encode("latin-1"))
    os.close(terminal)
    os.kill(child, signal.SIGKILL)
    os.waitpid(child, 0)
