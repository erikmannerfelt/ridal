# Interpolation

**Project → Interpolation** makes a map of a derived item, such as the ice
thickness, between the radargrams and within an outline. The map can be
downloaded as a GeoTIFF, which opens in QGIS by dragging it there. Ridal does
not keep the map: opening the page again works it out again from the picks as
they are then.

Interpolating needs the download scope `results` or above (see
{doc}`../deploy/accounts`).

## In short

1. Make a derived item on the **Layers** page, for instance the thickness as
   `median(bed)` (see {doc}`../reference/expressions`).
2. On the **Interpolation** page, choose it under **Interpolate**.
3. Add an outline of the glacier with **Add from a file…**. This needs the
   `operator` role, and the outline is then there for everyone in the project.
4. Look at the map, at **Uncertainty**, and at **How well it predicts**.
5. **Download GeoTIFF**.

Everything else has a default that is worked out from the values. An empty box
under **Settings of the method** shows what it came to.

## Outlines

An outline is a GeoPackage, a GeoJSON file or a zipped Shapefile of polygons
in any coordinate system. Only polygons within 5 km of a radargram are kept, so
a whole glacier inventory can be added as it is. GeoPackages and Shapefiles
need GDAL on the server; GeoJSON does not.

The polygons with values on them are used, unless others are chosen by clicking
them on the map or with an expression over their attributes:

```text
name == "Drønbreen"
area_km2 > 5 && year == 2020
attributes["Glacier name"].contains("breen")
```

A polygon of several parts is interpolated part by part, and a part that nobody
has measured is left empty rather than guessed. Holes, such as nunataks, are left out
of the map, and their edge counts as an edge of the glacier.

## Interpolating a part of it

A survey often covers only a part of a glacier, and what is far from every line
is little known. **Part to interpolate** says where the surface is wanted:

Near the lines
: Within a distance of a line. The distance suggested is about where the lines
  stop saying much, from the variogram.

Drawn on the map
: An area drawn by clicking its corners, which can then be dragged. It is kept
  in the browser it was drawn in.

Within another outline
: The polygons of another outline of the project, for an area that is to be
  shared or was made in QGIS.

This only cuts the surface to shape. Lines outside the part are still used, and
the edge of the glacier still counts, so the values are the same as in a surface
of the whole outline. The page says so when much of a surface is far from any
line.

## Resolution

The size of a cell is recommended as one of 0.1, 0.25, 0.5, 1, 2.5, 5, 10, 20,
50, 100, 200 or 500 m, and any other can be chosen under **Resolution**.

The recommendation is the coarsest cell in which the surface changes by less,
from one cell to the next, than a line may be off by, but not finer than a
fortieth of the distance between the lines. Larger cells round away something
that was measured. Smaller ones look smoother and tell no more, since between
the lines everything is interpolated anyway.

## What is known at the edge

The value is 0
: The thickness goes to 0 at the edge. This is the default for anything with a
  unit. Other values than 0 can be given.

The surface only ends there
: The edge says where to stop and nothing about the value. This is the default
  for something without a unit, such as the temperate fraction of the ice.

Where another polygon of the outline continues on the other side, as at an ice
divide, nothing is taken to be known in either case. Such an edge is dashed on
the map. **Not where another polygon continues** turns this off.

For the thickness of firn, use an outline of the firn area rather than of the
glacier.

## Where lines disagree

Two radargrams that cross rarely agree exactly, and an interpolation that goes
through both leaves a step or a spike there. Ridal takes both to be imperfect:
the difference is split between the two lines and fades out along each, before
anything is interpolated. How far off a line usually is, is estimated from all
the crossings, and can be given as **Line error**. The estimate is of what lines
usually differ by, so that a few places where someone followed the wrong
reflector do not decide it. A line error of 0 goes
through every value as it is.

## Methods

Kriging
: Ordinary kriging, with a variogram fitted to the values.

Kriging, thicker away from the edge
: Kriging of what is left when the value is taken to grow with the square root
  of the distance from the edge. It suits the thickness of a valley glacier
  whose lines do not reach the sides.

Smooth spline
: A thin-plate spline, whose smoothness is chosen by how well it predicts
  values that it was not shown.

**The best predictor** leaves out each radargram in turn, predicts it from the
others, and uses the method that is least wrong. With fewer than three
radargrams, parts of them are left out instead. The error of this test is
usually a better guide to how good the map is than the uncertainty, which holds
only as far as the model does.

Distances are straight lines, also across a nunatak or from one arm of a
glacier to another.
