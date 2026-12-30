# Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
"""Manual EDID orchestration regression. Registry/device/driver calls mocked."""

import contextlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import call, patch, Mock
import uuid
import edid_menu as m


class MenuTests(unittest.TestCase):
    endpoint = "{0.0.0.00000000}.{441f7c79-46cd-4823-9304-e2ac70e409f5}"
    binding = dict(
        endpoint=endpoint,
        container="container",
        monitor="TEST\\instance",
        adapter="PCI\\TEST\\GPU",
    )

    def setUp(self):
        root = m.ROOT / "build/edid-regression-20261023/fixtures"
        root.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=root)
        self.addCleanup(temp.cleanup)
        self.output = Path(temp.name) / "operation"

    def execute(self, **changes):
        values = dict(
            check_default=Mock(),
            support=Mock(
                side_effect=[dict(atmos=False, dtsx=False), dict(atmos=True, dtsx=True)]
            ),
            endpoint_binding=Mock(return_value=self.binding),
            ps=Mock(return_value="reloaded"),
        )
        values.update(changes)
        with contextlib.ExitStack() as stack:
            stack.enter_context(
                patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1)
            )
            for key, value in values.items():
                stack.enter_context(patch.object(m, key, value))
            plan = stack.enter_context(
                patch.object(
                    m.edid, "plan", return_value=dict(oldBlock="a", newBlock="b")
                )
            )
            mutate = stack.enter_context(patch.object(m.edid, "mutate"))
            result = m.enable(self.endpoint, self.output)
        self.assertEqual(
            json.loads((self.output / "result.json").read_text(encoding="utf8")), result
        )
        return result, values, plan, mutate

    def test_enable_writes_then_reloads_exact_gpu_then_verifies(self):
        result, values, plan, mutate = self.execute()
        self.assertTrue(
            result["verified"] and result["overrideApplied"] and result["reloaded"]
        )
        plan.assert_called_once_with(
            self.endpoint,
            self.binding["monitor"],
            self.output / "transaction",
            profile="both",
            binding=self.binding,
        )
        mutate.assert_called_once_with(
            str(self.output / "transaction" / "edid-plan.json"),
            binding=self.binding,
        )
        self.assertEqual(values["check_default"].call_count, 2)
        self.assertEqual(values["endpoint_binding"].call_count, 2)
        self.assertEqual(
            values["ps"].call_args.args[1:], ("-InstanceId", self.binding["adapter"])
        )

    def test_already_supported_is_noop(self):
        result, values, plan, mutate = self.execute(
            support=Mock(return_value=dict(atmos=True, dtsx=False))
        )
        self.assertTrue(result["verified"] and result["alreadySupported"])
        self.assertFalse(result["overrideApplied"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()
        values["endpoint_binding"].assert_not_called()

    def test_changed_default_never_writes(self):
        result, values, plan, mutate = self.execute(
            check_default=Mock(side_effect=ValueError("changed"))
        )
        self.assertFalse(result["verified"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_binding_failure_never_writes(self):
        result, values, plan, mutate = self.execute(
            endpoint_binding=Mock(side_effect=ValueError("ambiguous"))
        )
        self.assertFalse(result["verified"])
        plan.assert_not_called()
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_binding_changed_after_plan_never_writes(self):
        result, values, plan, mutate = self.execute(
            endpoint_binding=Mock(
                side_effect=[self.binding, dict(self.binding, monitor="other")]
            )
        )
        self.assertFalse(result["verified"])
        mutate.assert_not_called()
        values["ps"].assert_not_called()

    def test_reload_failure_retains_transaction_without_claiming_success(self):
        result, values, plan, mutate = self.execute(
            ps=Mock(side_effect=RuntimeError("reload failed"))
        )
        self.assertFalse(result["verified"])
        self.assertTrue(result["overrideApplied"])
        self.assertFalse(result["reloaded"])
        self.assertIn("plan", result)

    def test_unchanged_edid_is_not_reloaded(self):
        with (
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(m, "check_default"),
            patch.object(m, "support", return_value=dict(a=False)),
            patch.object(m, "endpoint_binding", return_value=self.binding),
            patch.object(
                m.edid,
                "plan",
                return_value=dict(
                    oldBlock="a", newBlock="a", oldBlockHadOverride=False
                ),
            ),
            patch.object(m.edid, "mutate") as mutate,
            patch.object(m, "ps") as reload,
        ):
            result = m.enable(self.endpoint, self.output)
        self.assertFalse(result["verified"])
        mutate.assert_not_called()
        reload.assert_not_called()

    def test_existing_override_is_reloaded_without_redundant_mutation(self):
        with (
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(m, "check_default") as check_default,
            patch.object(
                m,
                "support",
                side_effect=[
                    dict(atmos=False, dtsx=False),
                    dict(atmos=True, dtsx=True),
                ],
            ),
            patch.object(m, "endpoint_binding", return_value=self.binding) as binding,
            patch.object(
                m.edid,
                "plan",
                return_value=dict(oldBlock="a", newBlock="a", oldBlockHadOverride=True),
            ),
            patch.object(m.edid, "mutate") as mutate,
            patch.object(m, "ps", return_value="reloaded") as reload,
        ):
            result = m.enable(self.endpoint, self.output)
        self.assertTrue(result["verified"] and result["reloaded"])
        self.assertFalse(result["overrideApplied"])
        self.assertTrue(result["overrideAlreadyPresent"])
        self.assertEqual(result["afterSupport"], dict(atmos=True, dtsx=True))
        mutate.assert_not_called()
        reload.assert_called_once_with(
            m.Path(__file__).with_name("Reload-Display.ps1"),
            "-InstanceId",
            self.binding["adapter"],
            timeout=60,
        )
        self.assertEqual(check_default.call_count, 2)
        self.assertEqual(binding.call_count, 2)

    def test_transport_filter(self):
        self.assertTrue(m.eligible(9, "HDAUDIO", r"{1}.HDAUDIO\device"))
        for bus in ("USB", "ROOT", "SWD"):
            self.assertFalse(m.eligible(9, bus, r"{1}.HDAUDIO\device"))
        self.assertFalse(m.eligible(1, "HDAUDIO", r"{1}.HDAUDIO\device"))

    def test_verification_timeout_is_failure_even_after_write(self):
        with patch.object(m.time, "monotonic", side_effect=[0, 46]):
            result, values, plan, mutate = self.execute(
                support=Mock(return_value=dict(atmos=False, dtsx=False))
            )
        self.assertFalse(result["verified"])
        self.assertTrue(result["overrideApplied"] and result["reloaded"])

    def test_container_binding_requires_unique_active_monitor(self):
        sys.path.insert(0, str(m.ROOT / "modules/pipeline-init"))
        import edid_probe

        container = uuid.UUID("09390aef-9b55-5bf2-bff3-a83a03104203")
        props = {
            m.FORM: (9, m.w.REG_DWORD),
            m.ENUMERATOR: ("HDAUDIO", m.w.REG_SZ),
            m.INSTANCE: (r"{1}.HDAUDIO\device", m.w.REG_SZ),
            m.CONTAINER: (
                bytes.fromhex("4800000001000000") + container.bytes_le,
                m.w.REG_BINARY,
            ),
        }

        @contextlib.contextmanager
        def key(root, path):
            yield (
                props
                if path.endswith("Properties")
                else {"ContainerID": (str(container), m.w.REG_SZ)}
            )

        monitors = [dict(active_in_desktop=True, registry_identity="TEST\\one")]
        with (
            patch.object(m.w, "OpenKey", side_effect=key),
            patch.object(m.w, "QueryValueEx", side_effect=lambda k, n: k[n]),
            patch.object(edid_probe, "display_snapshot", return_value=monitors),
            patch.object(
                m,
                "ps",
                return_value=json.dumps(dict(monitor="TEST\\one", adapter="PCI\\GPU")),
            ) as query,
        ):
            self.assertEqual(m.endpoint_binding(self.endpoint)["monitor"], "TEST\\one")
            monitors.append(dict(active_in_desktop=True, registry_identity="TEST\\two"))
            with self.assertRaisesRegex(ValueError, "exactly one"):
                m.endpoint_binding(self.endpoint)
            self.assertEqual(query.call_count, 1)

    def test_check_default_uses_com_on_windows_without_powershell(self):
        with (
            patch.object(m.os, "name", "nt"),
            patch.object(
                m, "default_endpoint_com", return_value=self.endpoint.upper()
            ) as com,
            patch.object(m, "ps") as ps_mock,
        ):
            m.check_default(self.endpoint)
        com.assert_called_once_with(0)
        ps_mock.assert_not_called()

        with (
            patch.object(m.os, "name", "nt"),
            patch.object(
                m,
                "default_endpoint_com",
                return_value="{0.0.0.00000000}.{00000000-0000-0000-0000-000000000000}",
            ) as com,
            patch.object(m, "ps") as ps_mock,
        ):
            with self.assertRaisesRegex(ValueError, "Default render endpoint changed"):
                m.check_default(self.endpoint)
        com.assert_called_once_with(0)
        ps_mock.assert_not_called()

        with (
            patch.object(m.os, "name", "posix"),
            patch.object(
                m, "ps", return_value=json.dumps({"console": self.endpoint})
            ) as ps_mock,
        ):
            m.check_default(self.endpoint)
        ps_mock.assert_called_once()
        self.assertEqual(
            Path(ps_mock.call_args.args[0]).name, "Get-DefaultRenderEndpoint.ps1"
        )

    def test_support_uses_single_query_batch_call(self):
        payload = json.dumps(
            {
                "endpoint": self.endpoint,
                "supported": {
                    "DolbyAtmosForHomeTheater": True,
                    "DTSXForHomeTheater": False,
                },
                "active": "",
                "selected": "",
            }
        )
        with patch.object(m, "ps", return_value=payload) as ps_mock:
            result = m.support(self.endpoint)
        self.assertEqual(
            result,
            {"DolbyAtmosForHomeTheater": True, "DTSXForHomeTheater": False},
        )
        ps_mock.assert_called_once()
        self.assertEqual(Path(ps_mock.call_args.args[0]).name, "Spatial-Format.ps1")
        self.assertEqual(
            ps_mock.call_args.args[1:],
            (
                "-Action",
                "query-batch",
                "-Endpoint",
                self.endpoint,
                "-Formats",
                ",".join(m.HT),
            ),
        )

        malformed = json.dumps(
            {"endpoint": self.endpoint, "supported": {"DolbyAtmosForHomeTheater": True}}
        )
        with patch.object(m, "ps", return_value=malformed):
            with self.assertRaises(KeyError):
                m.support(self.endpoint)

    def test_enable_spawns_only_five_powershell_calls_for_single_poll(self):
        sys.path.insert(0, str(m.ROOT / "modules/pipeline-init"))
        import edid_probe
        from test_edid_transactions import Registry, fixture

        monitor = r"TEST0001\instance"
        subkey = (
            r"SYSTEM\CurrentControlSet\Enum\DISPLAY"
            + "\\"
            + monitor
            + r"\Device Parameters"
        )
        container = uuid.UUID("09390aef-9b55-5bf2-bff3-a83a03104203")
        guid = self.endpoint.split(".")[-1]
        reg = Registry(subkey, fixture(), {})
        reg.values[m.PROPS + "\\" + guid + "\\Properties"] = {
            m.FORM: (9, getattr(m.w, "REG_DWORD", 4)),
            m.ENUMERATOR: ("HDAUDIO", reg.REG_SZ),
            m.INSTANCE: (r"{1}.HDAUDIO\device", reg.REG_SZ),
            m.CONTAINER: (
                bytes.fromhex("4800000001000000") + container.bytes_le,
                reg.REG_BINARY,
            ),
        }
        reg.values[r"SYSTEM\CurrentControlSet\Enum\DISPLAY" + "\\" + monitor] = {
            "ContainerID": (str(container), reg.REG_SZ)
        }

        ps_calls = []
        spatial_responses = iter(
            [
                {name: False for name in m.HT},
                {name: True for name in m.HT},
            ]
        )

        def fake_ps(script, *args, timeout=15):
            name = Path(script).name
            ps_calls.append((name, args))
            if name == "Spatial-Format.ps1":
                return json.dumps(
                    {
                        "endpoint": self.endpoint,
                        "supported": next(spatial_responses),
                        "active": "",
                        "selected": "",
                    }
                )
            if name == "Resolve-EdidAdapter.ps1":
                return json.dumps(dict(monitor=monitor, adapter="PCI\\TEST\\GPU"))
            if name == "Reload-Display.ps1":
                return "reloaded"
            raise AssertionError(f"Unexpected PowerShell script: {name} {args}")

        with (
            patch.object(m.ctypes.windll.shell32, "IsUserAnAdmin", return_value=1),
            patch.object(
                m, "default_endpoint_com", return_value=self.endpoint
            ) as default_com,
            patch.object(m, "w", reg),
            patch.dict("sys.modules", winreg=reg),
            patch.object(
                edid_probe,
                "display_snapshot",
                return_value=[dict(active_in_desktop=True, registry_identity=monitor)],
            ),
            patch.object(m, "ps", side_effect=fake_ps),
        ):
            result = m.enable(self.endpoint, self.output)

        self.assertTrue(
            result["verified"] and result["overrideApplied"] and result["reloaded"]
        )
        self.assertEqual(default_com.call_args_list, [call(0), call(0)])
        self.assertEqual(
            [name for name, _ in ps_calls],
            [
                "Spatial-Format.ps1",
                "Resolve-EdidAdapter.ps1",
                "Resolve-EdidAdapter.ps1",
                "Reload-Display.ps1",
                "Spatial-Format.ps1",
            ],
        )
        expected_query_args = (
            "-Action",
            "query-batch",
            "-Endpoint",
            self.endpoint,
            "-Formats",
            ",".join(m.HT),
        )
        self.assertEqual(ps_calls[0][1], expected_query_args)
        self.assertEqual(ps_calls[4][1], expected_query_args)


if __name__ == "__main__":
    unittest.main()
