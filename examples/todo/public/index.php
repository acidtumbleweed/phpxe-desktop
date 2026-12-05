<?php

/*
 * The to-do app's front controller: every request that isn't a file in public/ comes here.
 * It runs the same in phpxe-desktop and in a browser (php -S): the desktop parts check Desktop::IsDesktop().
 */

use Acidtumbleweed\Phpxe\Assembly\AssemblyLoader;
use Acidtumbleweed\Phpxe\Assembly\Pipeline\Import\PhpImporter;
use App\Tasks;
use Phpxe\Desktop\Desktop;

require __DIR__ . '/../vendor/autoload.php';

$desktop = Desktop::IsDesktop();
$dataDir = $desktop ? Desktop::DataDir() : __DIR__ . '/../storage';
@mkdir($dataDir, 0775, true);
$tasks = new Tasks($dataDir . '/tasks.sqlite');

$path = parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH);
session_start();

if ($_SERVER['REQUEST_METHOD'] === 'POST')
{
    $id = (int)($_POST['id'] ?? 0);
    switch ($path)
    {
        case '/add':
            $tasks->Add((string)($_POST['title'] ?? ''));
            break;
        case '/toggle':
            $tasks->Toggle($id);
            break;
        case '/delete':
            $tasks->Delete($id);
            break;
        case '/clear':
            $n = $tasks->ClearDone();
            $_SESSION['message'] = "Cleared $n done " . ($n === 1 ? 'task' : 'tasks') . '.';
            break;
        case '/export':
            if ($desktop && ($file = Desktop::SaveFile(['title' => 'Export the list', 'name' => 'to-do.md'])) !== null)
            {
                file_put_contents($file, $tasks->Markdown());
                Desktop::Notify('List exported', basename($file));
                $_SESSION['message'] = 'Exported to ' . $file . '.';
            }
            break;
    }
    // Post, then redirect: reloading the page never sends the form twice.
    header('Location: /', true, 303);
    exit;
}

if ($path === '/api/tasks')
{
    header('Content-Type: application/json');
    echo json_encode($tasks->All());
    exit;
}

if ($path !== '/')
{
    http_response_code(404);
    echo 'Not found';
    exit;
}

$all = $tasks->All();
$done = count(array_filter($all, fn(array $t) => $t['done']));
$message = $_SESSION['message'] ?? '';
unset($_SESSION['message']);

$loader = new AssemblyLoader(__DIR__ . '/../build', new PhpImporter());
$loader->Context('index')
    ->Set('desktop', $desktop)
    ->Set('tasks', $all)
    ->Set('open', count($all) - $done)
    ->Set('done', $done)
    ->Set('message', $message)
    ->Execute();
