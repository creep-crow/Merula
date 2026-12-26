"""Regenerate the synthetic SOFA file for offline tests with netCDF4 1.7.6.

This fixture contains no human measurements. Six equally spaced axes share a
known two-tap coloration and equal total binaural power. The lateral responses
have a 7:1 amplitude ratio and a 14 + 1.5 sample interaural delay.
"""

from pathlib import Path

from netCDF4 import Dataset
import numpy as np


def generate(path):
    with Dataset(path, "w", format="NETCDF4") as file:
        file.Conventions = "SOFA"
        file.Version = "2.1"
        file.SOFAConventions = "SimpleFreeFieldHRIR"
        file.SOFAConventionsVersion = "1.0"
        file.DataType = "FIR"
        file.RoomType = "free field"
        file.Title = "Merula synthetic six-axis test responses"
        file.License = "Apache-2.0"
        for name, length in dict(I=1, C=3, R=2, E=1, N=32, M=6).items():
            file.createDimension(name, length)

        def position(name, shape, values, spherical=False):
            var = file.createVariable(name, "f8", tuple(shape))
            var.Type = "spherical" if spherical else "cartesian"
            var.Units = "degree, degree, metre" if spherical else "metre"
            var[:] = np.array(values).reshape(var.shape)

        position("ListenerPosition", "IC", [0, 0, 0])
        position("ListenerView", "IC", [1, 0, 0])
        position("ListenerUp", "IC", [0, 0, 1])
        position("ReceiverPosition", "RCI", [0, 0.0875, 0, 0, -0.0875, 0])
        position("EmitterPosition", "ECI", [0, 0, 0])
        position(
            "SourcePosition",
            "MC",
            [(0, 0, 1), (90, 0, 1), (180, 0, 1), (-90, 0, 1), (0, 90, 1), (0, -90, 1)],
            spherical=True,
        )
        rate = file.createVariable("Data.SamplingRate", "f8", ("I",))
        rate.Units = "hertz"
        rate[:] = 48000
        ir = np.zeros((6, 2, 32))
        ir[:, :, :2] = [0.5, 0.125]
        delay = np.zeros((6, 2))
        for source, near, far in [(1, 0, 1), (3, 1, 0)]:
            ir[source, near, :2] = [0.7, 0.175]
            ir[source, far, :2] = 0
            ir[source, far, 14:16] = [0.1, 0.025]
            delay[source, far] = 1.5
        file.createVariable("Data.IR", "f8", ("M", "R", "N"))[:] = ir
        file.createVariable("Data.Delay", "f8", ("M", "R"))[:] = delay


if __name__ == "__main__":
    generate(Path(__file__).with_name("phase0.sofa"))
