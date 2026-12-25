<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Logs;
use Astrolab\Support\Access;
use Astrolab\Support\Nginx;
use Illuminate\Contracts\View\View;
use Illuminate\Http\RedirectResponse;

/** How to add nginx's error log. Read as the website, so it knows what the website may read. */
final class NginxController
{
    public function __invoke(Logs $logs, Nginx $nginx): View|RedirectResponse
    {
        if (($source = $logs->nginxSource()) !== null) {
            return redirect()->to(route('astrolab.logs', ['source' => $source], false));
        }
        $found = $nginx->errorLog(public_path());

        $missing = $found === null ? null : Access::missing($found['file']);

        // Named only when the website may not read it: then the command allows that as well.
        return view('astrolab::nginx', ['found' => $found, 'user' => $missing === null ? '' : ' --user='.$missing['user']]);
    }
}
