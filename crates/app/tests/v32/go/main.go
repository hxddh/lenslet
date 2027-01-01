// Requests AWS refuses, and a search that finds nothing, from Go.
package main

import (
	"context"
	"log"
	"os"
	"time"

	"github.com/aws/aws-sdk-go-v2/config"
	"github.com/aws/aws-sdk-go-v2/service/dynamodb"
	"github.com/aws/aws-sdk-go-v2/service/dynamodb/types"
)

func text(s string) types.AttributeValue { return &types.AttributeValueMemberS{Value: s} }

func main() {
	ctx, table, id := context.Background(), "orders", "id"
	conf, err := config.LoadDefaultConfig(ctx)
	if err != nil {
		log.Fatal(err)
	}
	db := dynamodb.NewFromConfig(conf)
	_, err = db.CreateTable(ctx, &dynamodb.CreateTableInput{
		TableName:            &table,
		BillingMode:          types.BillingModePayPerRequest,
		KeySchema:            []types.KeySchemaElement{{AttributeName: &id, KeyType: types.KeyTypeHash}},
		AttributeDefinitions: []types.AttributeDefinition{{AttributeName: &id, AttributeType: types.ScalarAttributeTypeS}},
	})
	if err != nil {
		log.Fatal(err)
	}
	made := dynamodb.NewTableExistsWaiter(db, func(o *dynamodb.TableExistsWaiterOptions) { o.MinDelay = time.Second })
	if err := made.Wait(ctx, &dynamodb.DescribeTableInput{TableName: &table}, 20*time.Second); err != nil {
		log.Fatal(err)
	}
	put := func(item map[string]types.AttributeValue) error {
		_, err := db.PutItem(ctx, &dynamodb.PutItemInput{TableName: &table, Item: item})
		return err
	}
	switch os.Args[1] {
	case "fatal":
		if err := put(map[string]types.AttributeValue{"orderId": text("1")}); err != nil {
			log.Fatalf("save order: %v", err)
		}
	case "panics":
		if err := put(map[string]types.AttributeValue{"orderId": text("1")}); err != nil {
			panic(err)
		}
	case "not_there":
		if err := put(map[string]types.AttributeValue{"id": text("user#1"), "total": text("5")}); err != nil {
			log.Fatal(err)
		}
		found, err := db.GetItem(ctx, &dynamodb.GetItemInput{
			TableName: &table, Key: map[string]types.AttributeValue{"id": text("USER#1")},
		})
		if err != nil {
			log.Fatal(err)
		}
		log.Print(found.Item["total"].(*types.AttributeValueMemberS).Value)
	}
}
