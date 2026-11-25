"""Regressions for first-run dependency selection and resumption."""
import hashlib
import io
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import engine_install as engine


class Download(io.BytesIO):
    def geturl(self):
        return 'https://desktop.docker.com/example'


class EngineInstallTests(unittest.TestCase):
    def test_uses_ready_engine_without_starting_or_installing(self):
        with patch.object(engine, 'engine_ready', return_value=True), patch.object(engine, 'macos') as install:
            with patch.object(engine.sys, 'platform', 'darwin'):
                self.assertEqual(engine.ensure(False), 'existing')
        install.assert_not_called()

    def test_stops_if_prepared_engine_never_answers(self):
        with patch.object(engine, 'engine_ready', return_value=False), patch.object(engine, 'windows') as install:
            with patch.object(engine.sys, 'platform', 'win32'):
                with self.assertRaisesRegex(ValueError, 'final readiness'):
                    engine.ensure(True)
        install.assert_called_once_with(True)

    def test_rejects_corrupt_vendor_installer_then_allows_retry(self):
        url = 'https://desktop.docker.com/example'
        data = b'Docker installer'
        checksum = hashlib.sha256(data).hexdigest()
        with tempfile.TemporaryDirectory() as temp:
            target = Path(temp)/'installer'
            with patch.object(engine.urllib.request, 'build_opener') as opener:
                opener.return_value.open.side_effect = [Download(b'corrupt'), Download(data)]
                with self.assertRaisesRegex(ValueError, 'SHA-256'):
                    engine.trusted_download(url, target, checksum, max_bytes=100)
                self.assertFalse(target.exists())
                engine.trusted_download(url, target, checksum, max_bytes=100)
                self.assertEqual(target.read_bytes(), data)
                with self.assertRaises(FileExistsError):
                    engine.trusted_download(url, target, checksum, max_bytes=100)
                self.assertEqual(target.read_bytes(), data)

    def test_wsl_version_utf16_requires_no_elevation_when_ready(self):
        version = subprocess.CompletedProcess([], 0, 'WSL version: 2.5.1'.encode('utf-16-le'))
        status = subprocess.CompletedProcess([], 0, b'')
        with patch.object(engine, 'probe', side_effect=[version, status]), patch.object(engine.subprocess, 'run') as elev:
            engine.windows_prepare_wsl()
        elev.assert_not_called()

    def test_wsl_reboot_interrupts_bootstrap_before_docker_install(self):
        failed = subprocess.CompletedProcess([], 1, b'')
        accepted = subprocess.CompletedProcess([], 3010)
        with patch.object(engine, 'probe', return_value=failed), patch.object(engine.subprocess, 'run', return_value=accepted):
            with self.assertRaisesRegex(ValueError, 'Restart Windows and rerun'):
                engine.windows_prepare_wsl()

    def test_apt_distro_inputs(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)/'os-release'
            path.write_text('ID=ubuntu\nVERSION_CODENAME="noble"\n')
            self.assertEqual(engine.linux_release(path), ('ubuntu', 'noble'))
            path.write_text('ID=fedora\nVERSION_CODENAME=foo\n')
            with self.assertRaisesRegex(ValueError, 'Ubuntu and Debian'):
                engine.linux_release(path)
