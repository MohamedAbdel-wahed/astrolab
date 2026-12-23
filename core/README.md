# astrolab

The core of [Astrolab](https://github.com/MohamedAbdel-wahed/astrolab): analytics over product events and server logs, run inside your own
application or by the `astrolab` engine binary. Events are stored as files on your disk; there is no
server to operate.

Most applications want an adapter for their framework, not this crate:
[`astrolab-laravel`](https://crates.io/crates/astrolab-laravel) for Laravel for Rust, or the PHP and
Go packages listed in the [repository](https://github.com/MohamedAbdel-wahed/astrolab).

Before version 1.0 any release may change the API.
