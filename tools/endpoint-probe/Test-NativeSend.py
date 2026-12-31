# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
import ctypes as C
import unittest

import probe_harness

m = probe_harness.load_sibling("transport", "Native-Send.py")


class Tests(unittest.TestCase):
    def test_bounds_saturation_wrap_and_ownership(self):
        r = m.Receiver()
        lib = r.lib
        header = C.create_string_buffer(m.HEADER)
        data = C.create_string_buffer(m.PAYLOAD)
        sizes = (C.c_uint32 * 2)()
        try:
            with probe_harness.RingWriter(lib, r.config) as writer:
                self.assertEqual(
                    writer.send(b"{}", b"x", header_len=m.HEADER + 1, data_len=1), -1
                )
                self.assertEqual(
                    writer.send(b"{}", b"x", header_len=2, data_len=m.PAYLOAD + 1), -1
                )
                for turn in range(3):
                    for i in range(16):
                        raw = bytes([turn * 16 + i]) * 17
                        self.assertEqual(writer.send(b"{}", raw), 0)
                    self.assertEqual(writer.send(b"{}", b"x"), -2)
                    for i in range(16):
                        self.assertEqual(
                            lib.nsp_link_read(
                                r.handle, header, m.HEADER, data, m.PAYLOAD, sizes
                            ),
                            1,
                        )
                        self.assertEqual(
                            C.string_at(data, sizes[1]), bytes([turn * 16 + i]) * 17
                        )
                    self.assertEqual(
                        lib.nsp_link_read(
                            r.handle, header, m.HEADER, data, m.PAYLOAD, sizes
                        ),
                        0,
                    )
                raw = bytes(range(256)) * (m.PAYLOAD // 256) + bytes(m.PAYLOAD % 256)
                self.assertEqual(writer.send(b"{}", raw), 0)
                self.assertEqual(
                    lib.nsp_link_read(
                        r.handle, header, m.HEADER, data, m.PAYLOAD, sizes
                    ),
                    1,
                )
                self.assertEqual(C.string_at(data, sizes[1]), raw)
        finally:
            self.assertTrue(r.finish()["threadStopped"])

    def test_idle_stop(self):
        r = m.Receiver()
        r.start(lambda *_: self.fail("No packets expected"))
        self.assertTrue(r.finish()["passed"])


if __name__ == "__main__":
    unittest.main()
