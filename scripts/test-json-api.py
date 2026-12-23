#!/usr/bin/env python3
"""Exercise the real backend with an isolated HOME and a private pasteboard.

CLIPZ_PASTEBOARD points the backend at a uniquely named pasteboard, so these
tests never read or write the user's clipboard or history.
"""

import base64
import json
import os
from pathlib import Path
import selectors
import struct
import subprocess
import tempfile
import time
import unittest
import uuid


ROOT = Path(__file__).resolve().parents[1]
BACKEND = ROOT / "zig-out/bin/clipz"
TEXT = "public.utf8-plain-text"
PNG = base64.b64decode(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg=="
)
JPEG = b"\xff\xd8\xfftest image"


def tiff():
    """A 1x1 grayscale TIFF."""
    tags = [(256, 3, 1), (257, 3, 1), (258, 3, 8), (259, 3, 1), (262, 3, 1), (273, 4, 8), (278, 3, 1), (279, 4, 1)]
    directory = struct.pack("<H", len(tags))
    directory += b"".join(struct.pack("<HHII", tag, kind, 1, value) for tag, kind, value in tags)
    return b"II\x2a\x00" + struct.pack("<I", 10) + b"\x80\x00" + directory + b"\x00" * 4


class JsonApiTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="api-test-", dir=ROOT / ".zig-cache")
        self.home = Path(self.temp.name)
        self.history = self.home / ".clipz_history.json"
        self.pasteboard = f"clipz-test-{uuid.uuid4()}"
        self.process = None

    def tearDown(self):
        if self.process is not None:
            self.close()
        self.script("board.releaseGlobally")
        self.temp.cleanup()

    def script(self, body):
        source = (
            "ObjC.import('AppKit');"
            f"const board = $.NSPasteboard.pasteboardWithName('{self.pasteboard}');"
            f"{body};"
        )
        run = subprocess.run(["osascript", "-l", "JavaScript"], input=source.encode(), check=True, capture_output=True)
        return run.stdout.decode().strip()

    def copy(self, representations):
        body = "board.clearContents;"
        for name, data in representations.items():
            encoded = base64.b64encode(data).decode()
            body += (
                f"board.setDataForType($.NSData.alloc.initWithBase64EncodedStringOptions('{encoded}', 0),"
                f" '{name}');"
            )
        self.script(body)

    def close(self):
        if self.process.poll() is None:
            self.process.kill()
            self.process.wait()
        self.selector.close()
        self.process.stdin.close()
        self.process.stdout.close()

    def spawn(self, *args):
        env = dict(os.environ, HOME=str(self.home), CLIPZ_PASTEBOARD=self.pasteboard)
        return subprocess.Popen(
            [str(BACKEND), "--json-api", *args, "--low-power"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL,
            env=env,
        )

    def start(self, *args):
        if self.process is not None:
            self.assertIsNotNone(self.process.poll(), "Previous backend must exit before restart")
            self.close()
        self.buffer = b""
        self.process = self.spawn(*args)
        self.selector = selectors.DefaultSelector()
        self.selector.register(self.process.stdout, selectors.EVENT_READ)
        self.assertEqual(self.read_message()["type"], "ready")
        return self.read_message()

    def read_message(self, timeout=10):
        deadline = time.monotonic() + timeout
        while b"\n" not in self.buffer:
            remaining = deadline - time.monotonic()
            self.assertTrue(remaining > 0 and self.selector.select(remaining), "Timed out waiting for a frame")
            data = os.read(self.process.stdout.fileno(), 65536)
            self.assertTrue(data, f"Backend closed stdout; exit={self.process.poll()}")
            self.buffer += data
        line, self.buffer = self.buffer.split(b"\n", 1)
        return json.loads(line)

    def wait_for(self, predicate):
        for _ in range(100):
            message = self.read_message()
            if predicate(message):
                return message
        self.fail("Too many messages without the expected response")

    def wait_for_current(self):
        entries = self.wait_for(lambda m: m["type"] == "entries" and any(e["isCurrent"] for e in m["data"]))
        return entries["data"]

    def send(self, command):
        self.process.stdin.write((command + "\n").encode())
        self.process.stdin.flush()

    def quit(self):
        self.send("quit")
        self.assertEqual(self.process.wait(timeout=10), 0)

    def seed(self, entries):
        self.history.write_text(json.dumps({"version": 4, "next_id": 10, "entries": entries}))

    @staticmethod
    def entry(entry_id, content, kind="text", pinned=False):
        return {"id": entry_id, "content": content, "timestamp": 1, "type": kind, "pinned": pinned}

    def test_selection_answers_once_restores_text_and_is_flushed_by_quit(self):
        text = "\x1b[31mline one\nline two\x1b[0m"
        self.seed([self.entry(1, text)])
        self.copy({TEXT: b"captured on startup"})
        self.start()
        self.assertEqual(self.wait_for_current()[0]["content"], "captured on startup")
        self.send("select-entry-id:1")
        self.assertEqual(self.read_message(), {"type": "select-success", "id": 1})
        self.assertEqual(self.read_message()["data"][0]["id"], 1)
        # Clipz must not capture its own write or repeat the history.
        with self.assertRaises(AssertionError):
            self.read_message(timeout=0.8)
        self.quit()
        saved = json.loads(self.history.read_text())["entries"]
        self.assertEqual([e["id"] for e in saved], [10, 1])
        # The pasteboard outlives the backend; a fresh history captures it back.
        self.history.unlink()
        self.start()
        self.assertEqual(self.wait_for_current()[0]["content"], text)
        self.quit()

    def test_formatting_is_restored_unless_plain_text_is_asked_for(self):
        rtf = rb"{\rtf1 \b bold}"
        self.copy({TEXT: b"bold", "public.rtf": rtf, "public.html": b"<b>bold</b>"})
        self.start()
        self.send("source-app:com.example.editor Some Editor")
        entry = self.wait_for_current()[0]
        self.assertEqual((entry["content"], entry["rich"], entry["app"]), ("bold", True, None))
        formatting = next((self.home / "Library/Application Support/Clipz/images").iterdir())
        self.assertEqual(formatting.stat().st_mode & 0o777, 0o600)

        restored = "ObjC.unwrap(board.stringForType('public.rtf'))"
        self.send(f"select-entry-id:{entry['id']}")
        self.wait_for_current()
        self.assertEqual(self.script(restored), rtf.decode())
        self.send(f"select-plain-id:{entry['id']}")
        self.wait_for_current()
        self.assertEqual(self.script(restored), "")

        self.send(f"remove-entry-id:{entry['id']}")
        self.read_message()
        self.assertEqual(self.read_message()["undoable"], 1)
        self.send("undo")
        restored = self.read_message()
        self.assertEqual((restored["undoable"], restored["data"][0]["rich"]), (0, True))
        self.send(f"remove-entry-id:{entry['id']}")
        self.quit()
        self.assertFalse(formatting.exists())

    def test_failed_selection_and_bad_commands_report_errors(self):
        self.seed([self.entry(1, str(self.home / "missing.png"), "image")])
        self.start()
        cases = {
            "select-entry-id:1": ("restore", "missing"),
            "select-entry-id:99": ("restore", "no longer"),
            "remove-entry-id:x": ("command", "Invalid"),
            "nonsense": ("command", "Unknown"),
            "x" * 5000: ("command", "too long"),
        }
        for command, (source, message) in cases.items():
            self.send(command)
            failure = self.read_message()
            self.assertEqual((failure["type"], failure["source"]), ("error", source))
            self.assertIn(message, failure["message"])
        self.quit()

    def test_oversized_copy_warns_once_until_the_next_copy(self):
        self.copy({TEXT: b"x" * 1100000})
        self.start()
        self.assertEqual(self.read_message()["source"], "capture")
        self.copy({TEXT: b"small"})
        remaining = [self.read_message(), self.read_message()]
        self.assertEqual({m["type"] for m in remaining}, {"entries", "error-resolved"})
        self.quit()

    def test_pause_and_limits_are_applied_at_startup_and_live(self):
        self.seed([self.entry(i, f"old {i}") for i in range(1, 6)])
        self.copy({TEXT: b"private"})
        self.assertEqual(len(self.start("--paused", "--max-entries=3")["data"]), 3)
        self.send("max-entries:2")
        self.assertEqual(len(self.read_message()["data"]), 2)
        self.send("resume")
        self.send("get-entries")
        self.read_message()
        self.copy({TEXT: b"public"})
        self.send("capture")
        self.assertEqual([e["content"] for e in self.wait_for_current()], ["public", "old 5"])
        self.send("expire-days:1")
        self.assertEqual([e["content"] for e in self.read_message()["data"]], ["public"])
        self.quit()

    def test_history_belongs_to_one_process(self):
        self.start()
        other = self.spawn()
        output, _ = other.communicate(timeout=10)
        self.assertEqual(other.returncode, 1)
        self.assertIn("Another copy", json.loads(output)["message"])
        self.quit()

    def test_corrupt_history_is_preserved_and_reported(self):
        damaged = b'{"entries": broken'
        self.history.write_bytes(damaged)
        failure = self.start()
        self.assertEqual(failure["source"], "recovery")
        self.assertIn("preserved", failure["message"])
        self.copy({TEXT: b"new"})
        self.wait_for_current()
        self.quit()
        backups = list(self.home.glob(".clipz_history.json.corrupt*"))
        self.assertEqual(backups[0].read_bytes(), damaged)
        self.assertEqual(json.loads(self.history.read_text())["version"], 4)

    def test_images_are_private_durable_and_deduplicated(self):
        images = self.home / "Library/Application Support/Clipz/images"
        for kind, data, extension, signature in (
            ("public.png", PNG, ".png", PNG),
            ("public.jpeg", JPEG, ".jpg", JPEG),
            ("public.tiff", tiff(), ".png", b"\x89PNG"),
        ):
            with self.subTest(kind):
                self.history.unlink(missing_ok=True)
                self.copy({kind: data})
                self.start()
                entry = self.wait_for_current()[0]
                self.assertEqual(entry["type"], "image")
                path = Path(entry["content"])
                self.assertEqual((path.parent, path.suffix), (images, extension))
                self.assertTrue(path.read_bytes().startswith(signature))
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                self.assertEqual(images.stat().st_mode & 0o777, 0o700)
                self.quit()

                # Restarting captures the same bytes into a new file, which must go.
                self.start()
                current = self.wait_for_current()
                self.assertEqual([(e["id"], e["content"]) for e in current], [(entry["id"], str(path))])
                self.quit()
                self.assertEqual(list(images.iterdir()), [path])
                path.unlink()


if __name__ == "__main__":
    unittest.main()
