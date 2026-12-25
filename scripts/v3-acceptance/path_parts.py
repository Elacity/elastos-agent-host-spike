"""What another path's file defines, without the journey at its end."""
from pathlib import Path


def of_path(number):
    file, = Path(__file__).parent.glob(f"path-{number:02d}-*.py")
    names = {"__name__": f"path_{number}", "__file__": str(file)}
    exec(compile(file.read_text().split("\nwith Case(")[0], str(file), "exec"), names)
    return names
