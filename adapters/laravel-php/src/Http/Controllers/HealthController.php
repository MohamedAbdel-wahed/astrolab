<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Health;
use Illuminate\Contracts\View\View;

final class HealthController
{
    public function __invoke(Health $health): View
    {
        return view('astrolab::health', ['groups' => $health->groups()]);
    }
}
