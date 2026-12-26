<?php

declare(strict_types=1);

namespace Tests\Feature;

use App\Repository\DemoRepository;
use App\Support\ConnectionInterface;
use App\Support\ContainerFactory;
use Dotenv\Dotenv;
use PDO;
use PHPUnit\Framework\TestCase;
use Throwable;

/**
 * 데모 정리 SQL 검증(실 DB). 모든 회원을 지우는 쿼리라 트랜잭션 안에서 실행하고 되돌린다.
 */
final class DemoRepositoryTest extends TestCase
{
    private PDO $pdo;
    private DemoRepository $repository;

    protected function setUp(): void
    {
        $root = dirname(__DIR__, 2);
        if (is_file($root . '/.env')) {
            Dotenv::createImmutable($root)->safeLoad();
        }

        try {
            $db = ContainerFactory::build()->get(ConnectionInterface::class);
            self::assertInstanceOf(ConnectionInterface::class, $db);
            $this->pdo = $db->pdo();
        } catch (Throwable $e) {
            self::markTestSkipped('DB 미가용: ' . $e->getMessage());
        }

        $this->repository = new DemoRepository($db);
        $this->pdo->beginTransaction();
    }

    protected function tearDown(): void
    {
        if (isset($this->pdo) && $this->pdo->inTransaction()) {
            $this->pdo->rollBack();
        }
    }

    public function testDeleteAllRemovesWithdrawnUsersAndLoginRecords(): void
    {
        $insert = $this->pdo->prepare(
            "INSERT INTO users (email, password_hash, affiliation, role, name, contact, terms_agreed_at, third_party_agreed_at, created_at, deleted_at)
             VALUES (?, 'x', 'aivance', 3, '가상', '010-0000-0000', NOW(), NOW(), NOW(), ?)",
        );
        $insert->execute(['demo-repo-a@demo.invalid', null]);
        $insert->execute(['demo-repo-b@demo.invalid', '2026-01-01 00:00:00']);
        $this->pdo->exec(
            "INSERT INTO login_events (email, ip, user_agent, success, occurred_at, created_at)
             VALUES ('demo-repo-a@demo.invalid', '203.0.113.1', 'test', 1, NOW(), NOW())",
        );

        self::assertGreaterThanOrEqual(2, $this->repository->deleteAll());

        self::assertSame(0, $this->repository->countUsers());
        foreach (['refresh_tokens', 'email_verifications', 'login_events', 'client_logs'] as $table) {
            $stmt = $this->pdo->query("SELECT COUNT(*) FROM {$table}");
            self::assertNotFalse($stmt);
            self::assertSame(0, (int) $stmt->fetchColumn(), $table);
        }
    }
}
