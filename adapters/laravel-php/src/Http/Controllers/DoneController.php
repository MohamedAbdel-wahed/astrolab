<?php

declare(strict_types=1);

namespace Astrolab\Http\Controllers;

use Astrolab\Dashboard\Logs;
use Astrolab\Exceptions\AstrolabException;
use Illuminate\Http\JsonResponse;
use Illuminate\Http\RedirectResponse;
use Illuminate\Http\Request;

/** Marks a problem of a log as done, or takes the mark away. */
final class DoneController
{
    public function __invoke(Request $request, Logs $logs): JsonResponse|RedirectResponse
    {
        // Without a session nothing shows that the click was made on a page of the dashboard.
        abort_unless($request->hasSession(), 404);
        $done = ! $request->has('undo');
        $which = $request->input($done ? 'done' : 'undo');
        [$source, $id] = explode('/', is_string($which) ? $which : '', 2) + ['', ''];
        abort_unless($id !== '' && in_array($source, $logs->sources(), true), 404);

        try {
            $trouble = $logs->mark($source, $id, $done);
        } catch (AstrolabException) {
            $trouble = 'The engine did not answer, so nothing was marked.';
        }
        if ($request->expectsJson()) {
            return new JsonResponse(['message' => $trouble], $trouble === null ? 200 : 409);
        }

        // Back to where the click was, and only to an address of this site.
        $back = $request->input('back');
        $home = route('astrolab.overview', absolute: false);
        $ours = is_string($back) && str_starts_with($back, $home) && preg_match('#^/(?![/\\\\])[^\x00-\x20\\\\]*$#D', $back) === 1;

        return ($trouble === null ? redirect()->to($ours ? $back : $home) : redirect()->to($ours ? $back : $home)->with('astrolab-trouble', $trouble));
    }
}
