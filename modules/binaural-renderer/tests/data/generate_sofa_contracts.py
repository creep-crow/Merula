"""Regenerate synthetic SOFA parser fixtures with netCDF4 1.7.6 and NumPy.

All values are synthetic. M and R have the same size. For rooms E and N
also have that size, so neither tensor order nor broadcasting can be guessed.
"""

from pathlib import Path

from netCDF4 import Dataset
import numpy as np


def generate(axes, delay_axes, orientation=None):
    room = len(axes) == 4
    legacy = axes == "MREN" and delay_axes == "IRE"
    suffix = f"-{orientation}" if orientation else ""
    path = Path(__file__).with_name(f"{axes}-{delay_axes}{suffix}.sofa")
    with Dataset(path, "w", format="NETCDF4") as file:
        file.Conventions = "SOFA"
        file.Version = "1.0" if legacy else "2.1"
        file.SOFAConventions = (
            "MultiSpeakerBRIR"
            if legacy
            else "SingleRoomMIMOSRIR"
            if room
            else "SimpleFreeFieldHRIR"
        )
        file.SOFAConventionsVersion = "0.3" if legacy else "1.0"
        file.DataType = "FIRE" if legacy else "FIR-E" if room else "FIR"
        file.RoomType = "reverberant" if legacy else "shoebox" if room else "free field"
        file.Title = "Merula synthetic SOFA axis test"
        file.License = "Apache-2.0"
        frames = 1024 if orientation else 2 if room else 512
        dims = dict(I=1, C=3, R=2, E=2 if room else 1, N=frames, M=2)
        for name, length in dims.items():
            file.createDimension(name, length)

        def put(name, shape, values, **attributes):
            filters = {}
            if name == "Data.IR":
                filters = dict(compression="zlib", shuffle=True, fletcher32=True)
            var = file.createVariable(name, "f8", tuple(shape), **filters)
            var.setncatts(attributes)
            var[:] = np.array(values).reshape(var.shape)

        cart = dict(Type="cartesian", Units="metre")
        sphere = dict(Type="spherical", Units="radian, radian, metre")
        positions = [[1, 1, 0], [1, 0, 0]]
        put("ListenerPosition", "MC", positions, **cart)
        # Same two frames in two encodings. The listener's up is world +Y.
        mixed = dict(Type="Spherical", Units="deg, radians, meters")
        if orientation == "inherited":
            put("ListenerView", "MC", [[0, 0, 1], [180, 0, 1]], **mixed)
            put("ListenerUp", "IC", [90, 0, 1])
        elif orientation == "explicit":
            put("ListenerView", "MC", [[1, 0, 0], [-1, 0, 0]], **cart)
            put("ListenerUp", "IC", [90, 0, 1], **mixed)
        else:
            put("ListenerView", "MC", [[np.pi / 2, 0, 0], [0, 0, 1]], **sphere)
            put("ListenerUp", "IC", [0, 0, 1])
        # File receiver 0 is the right ear at M=0 and the left at M=1.
        ears = np.zeros((2, 3, 2))
        ears[:, 1, :] = [[-0.08, 0.08], [0.08, -0.08]]
        put("ReceiverPosition", "RCM", ears, **cart)
        if orientation == "inherited":
            put("SourceView", "IC", [90, 0, 1], **mixed)
            put("SourceUp", "IC", [0, np.pi / 2, 1])
        else:
            put("SourceView", "IC", [0, 1, 0], **cart)
            put("SourceUp", "IC", [0, 0, 1])
        if room:
            put("SourcePosition", "MC", positions, **cart)
            put("EmitterPosition", "ECI", [[1, 0, 0], [0, 1, 0]], **cart)
            if orientation:
                put("Data.SamplingRate", "M", [32000, 192000], Units="Hz")
                ir = np.zeros((2, 2, 2, frames))
                ir[0, :, :, 320] = [[1, 2], [3, 4]]
                ir[1, :, :, 512] = [[5, 6], [7, 8]]
            else:
                put("Data.SamplingRate", "I", [48000], Units="hertz")
                m, r, e, n = np.indices((2, 2, 2, 2))
                ir = 1000 * m + 100 * r + 10 * e + n + 1
            if axes == "MRNE":
                ir = ir.transpose((0, 1, 3, 2))
        else:
            down = -np.arctan(1 / np.sqrt(2))
            points = [[np.pi / 2, 0, 1], [-np.pi / 4, down, np.sqrt(3)]]
            put("SourcePosition", "MC", points, **sphere)
            put("EmitterPosition", "ECI", [0, 0, 0], **cart)
            put("Data.SamplingRate", "M", [44100, 96000], Units="hertz")
            ir = np.zeros((2, 2, 512))
            ir[0, :, 147] = [0.5, 1]
            ir[1, :, 160] = [0.5, 1]
        put("Data.IR", axes, ir)
        delay_count = np.prod([dims[axis] for axis in delay_axes])
        if orientation:
            put("Data.Delay", delay_axes, [-0.5, 0.25, 1.5, 4, -2, 0, 0.75, 6.25])
        else:
            put("Data.Delay", delay_axes, np.arange(delay_count) + 0.25)


def compatibility_fixtures():
    from generate_profile import generate as generate_cardinal

    path = Path(__file__).with_name("MRN-ARI.sofa")
    generate_cardinal(path)
    with Dataset(path, "r+") as file:
        file.APIName = "ARI SOFA API for Matlab/Octave"
        file.APIVersion = "1.1.0"
        file["ReceiverPosition"][:] *= -1
    generate("MRNE", "MRE", "inherited")
    generate("MREN", "MRE", "explicit")


if __name__ == "__main__":
    for shape in ("II", "MI", "IR"):
        generate("MRN", shape)
    for shape in ("IRI", "MRI", "MRE"):
        generate("MRNE", shape)
    generate("MREN", "IRE")
    generate("MREN", "MRE")
    # Invalid layouts with the same physical shape as the valid MRN-IR case.
    generate("RMN", "IR")
    generate("MRN", "RI")
    compatibility_fixtures()
