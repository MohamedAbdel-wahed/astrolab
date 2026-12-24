<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Health;
use Illuminate\Contracts\View\View;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\Request;

final class HealthController
{
    /** The page, or for the script on the other pages only how many things need fixing. */
    public function __invoke(Request $request, Health $health): View|JsonResponse
    {
        $groups = $health->groups();

        return $request->ajax()
            ? new JsonResponse(['failing' => count($groups['FAIL'])], 200, ['Cache-Control' => 'no-store, private'])
            : view('astrolab::health', ['groups' => $groups]);
    }
}
