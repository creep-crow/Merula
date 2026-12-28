"""Rebuild the offline holdouts using netCDF4 1.7.6 and NumPy 2.5.4.

The synthetic sphere has a low-frequency Kuhn ITD and a positive,
band-limited shadow around each ear. The two-tap common colour cancels
under diffuse-field EQ. This is an analytical fixture, not a measured head.
"""

from pathlib import Path

from netCDF4 import Dataset
import numpy as np


def generate(order, cut=False):
    index = np.arange(1320)
    z = 1 - 2 * (index + 0.5) / len(index)
    az = index * np.pi * (3 - np.sqrt(5))
    xyz = np.stack(
        [np.sqrt(1 - z * z) * trig(az) for trig in (np.cos, np.sin)] + [z], axis=1
    )
    # Do not store held-out responses in the file, even for CTF estimation.
    train = index % 11 != 5
    if cut:
        train &= z >= np.sin(np.deg2rad(-40))
    xyz = xyz[train]
    side = xyz[:, 1:2] * np.array([1, -1])
    terms = [1.0, 0.16, 0.08, 0.095, 0.07][: order + 1]
    pressure = np.polynomial.legendre.legval(side, terms)
    ir = np.zeros((len(xyz), 2, 32))
    ir[:, :, 12] = pressure
    ir[:, :, 13] = -0.35 * pressure
    delay = 24 - (1.5 * 0.0875 * 48000 / 343) * side

    suffix = "-cap" if cut else ""
    path = Path(__file__).with_name(f"holdout-{order}oa{suffix}.sofa")
    with Dataset(path, "w", format="NETCDF4") as file:
        file.Conventions = "SOFA"
        file.Version = "2.1"
        file.SOFAConventions = "SimpleFreeFieldHRIR"
        file.SOFAConventionsVersion = "1.0"
        file.DataType = "FIR"
        file.RoomType = "free field"
        file.Title = f"Merula synthetic spherical head, degree {order}, training rows"
        file.License = "Apache-2.0"
        for name, size in dict(I=1, C=3, M=len(xyz), N=32, E=1, R=2).items():
            file.createDimension(name, size)

        def add(name, shape, values, **attrs):
            var = file.createVariable(name, "f8", tuple(shape), compression="zlib")
            var.setncatts(attrs)
            var[:] = np.asarray(values).reshape(var.shape)

        cart = dict(Type="cartesian", Units="metre")
        sph = dict(Type="spherical", Units="degree, degree, metre")
        add("ListenerPosition", "IC", [0, 0, 0], **cart)
        add("ListenerView", "IC", [0, 0, 1], **sph)
        add("ListenerUp", "IC", [0, 90, 1], **sph)
        add("ReceiverPosition", "RCI", [[0, 0.0875, 0], [0, -0.0875, 0]], **cart)
        add("SourcePosition", "MC", xyz, **cart)
        add("EmitterPosition", "ECI", [0, 0, 0], **cart)
        add("Data.IR", "MRN", ir)
        add("Data.Delay", "MR", delay)
        add("Data.SamplingRate", "I", [48000], Units="hertz")


if __name__ == "__main__":
    generate(3)
    generate(4)
    generate(4, cut=True)
