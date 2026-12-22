# Citing Ridal

Ridal does not have a paper of its own yet. Until it does, please cite
Mannerfelt et al. (2026), which Ridal was mainly developed for and which
explains most of its core:

> Mannerfelt, E. S., Enzenhofer, U., Innanen, S., Abderhalden, J. M.,
> Ploeg, K., Brunner, J., Gillespie, M. K., Kleber, G. E., Kolar, J.,
> Moholdt, G., Solem, S. and Hodson, A. (2026): Glacier thickness, thermal
> regime and subjective uncertainty from ground-penetrating radar of 25
> Svalbard glaciers. *Journal of Glaciology*, 72, e109.
> https://doi.org/10.1017/jog.2026.10221

```bibtex
@article{mannerfelt2026glacier,
  author  = {Mannerfelt, Erik Schytt and Enzenhofer, Ursula and Innanen, Satu and Abderhalden, Jogscha Miriam and Ploeg, Karlijn and Brunner, Johannes and Gillespie, Mette Kusk and Kleber, Gabrielle Emma and Kolar, Jonathan and Moholdt, Geir and Solem, Solveig and Hodson, Andrew},
  title   = {Glacier thickness, thermal regime and subjective uncertainty from ground-penetrating radar of 25 {Svalbard} glaciers},
  journal = {Journal of Glaciology},
  volume  = {72},
  pages   = {e109},
  year    = {2026},
  doi     = {10.1017/jog.2026.10221},
}
```

Please also state the version you used, which `ridal --version` and
`ridal.version` print, for example by citing the software itself:

> Mannerfelt, E. S. and contributors: Ridal, version X.Y.Z,
> https://github.com/erikmannerfelt/ridal

```bibtex
@software{ridal,
  author  = {Mannerfelt, Erik Schytt and contributors},
  title   = {Ridal},
  version = {X.Y.Z},
  url     = {https://github.com/erikmannerfelt/ridal},
}
```

The version matters, since processing changes between versions. Every NetCDF
file that Ridal writes records the version that wrote it (`ridal_version`)
and how it was processed (`processing_steps`), and both are worth stating in
a methods section as well.

## Papers that have used Ridal

- Kleber et al. (2023): [Groundwater springs formed during glacial retreat are a large source of methane in the high Arctic](https://doi.org/10.1038/s41561-023-01210-6). *Nature Geoscience*.
- Harcourt et al. (2026): [Surging glaciers in Svalbard: Observing their distribution, characteristics and evolution](https://doi.org/10.1016/j.earscirev.2026.105410). *Earth-Science Reviews*.
- Kleber et al. (2026): [Subglacial geology and thermal conditions regulate methane emissions from Svalbard glaciers](https://doi.org/10.1038/s41467-026-77190-z). *Nature Communications*.
- Mannerfelt et al. (2026): [Glacier thickness, thermal regime and subjective uncertainty from ground-penetrating radar of 25 Svalbard glaciers](https://doi.org/10.1017/jog.2026.10221). *Journal of Glaciology*.

If you have published something that used Ridal,
[open an issue](https://github.com/erikmannerfelt/ridal/issues) or a pull
request to add it here.
