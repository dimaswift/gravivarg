# ADR 0007: SolidCraft CAD as the asset source; cooked artifacts in packages

Status: accepted (2026-12-03)

Parts are parametric SolidCraft designs cooked headlessly by `solidcraft-cli` (0.5–1.5 s/part)
into GLB + measurements, then converted: units/axes, LODs, quantization, exact 2D colliders from
the silhouette via polygon booleans + convex decomposition (parry's VHACD fills holes — rejected),
mass/inertia/anchors from CAD. Textures are procedural shaders (no UVs needed).
