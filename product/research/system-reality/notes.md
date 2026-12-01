# system-reality notes
Cost arithmetic (30 releases x 500 MB, 20 downloads each, 30-day TTL):
- egress: 30 x 20 x 0.5 GB = 300 GB; (300 - 100 free) x $0.09 = $18
- storage: 30 x 0.5 GB = 15 GB live, about 19 GB with 7-day grace; x $0.023 = $0.44
- upload requests: 500 MB / 8 MiB = 60 parts + create + complete = 62 PUT x 30 = 1,860
- NAT without S3 gateway endpoint: (300 + 15) GB x $0.045 = $14
- list: 500 links / 10 per GetParametersByPath page = 50 sequential calls x 30-50 ms = 1.5-2.5 s
- SSM burst: 500 ids / 15 s cache = 33 GetParameter/s worst case, under 40 TPS default
- upload: 100 MB / 2 s = 50 MB/s = 400 Mbit/s
Nothing here was measured. Full reasoning and sources are in product/technical.md.
