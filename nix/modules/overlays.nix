{ inputs, ... }:
{
  flake.overlays.default =
    final: _:
    let
      mkZoddy = import ../toolchain.nix { inherit inputs; };
    in
    {
      zoddy = mkZoddy final;
    };
}
