"""What the checks of `fprime-gk tui` require."""


def require(what, condition, detail=""):
    assert condition, f"{what}\n{detail}"[:3000]
